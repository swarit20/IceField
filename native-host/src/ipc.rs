use super::{decode_len, frame, Browser, Offer};
use anyhow::{ensure, Context, Result};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use uuid::Uuid;
pub trait Stream: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Stream for T {}
pub type Channel = Box<dyn Stream>;
#[derive(Serialize, Deserialize)]
struct Endpoint {
    address: String,
    server: String,
    client: String,
}
#[derive(Serialize, Deserialize)]
struct Envelope {
    client: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    offer: Option<Offer>,
    #[serde(default)]
    presence: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    browser: Option<Browser>,
    #[serde(default)]
    owned: bool,
    #[serde(default)]
    interactive: bool,
}
pub enum Request {
    Presence(Browser),
    Download(Offer, bool, bool),
}

pub async fn read<T: DeserializeOwned>(s: &mut (impl AsyncRead + Unpin + ?Sized)) -> Result<T> {
    let mut prefix = [0; 4];
    s.read_exact(&mut prefix).await?;
    let mut buf = vec![0; decode_len(prefix)?];
    s.read_exact(&mut buf).await?;
    Ok(serde_json::from_slice(&buf)?)
}
pub async fn send<T: Serialize>(s: &mut (impl AsyncWrite + Unpin + ?Sized), msg: &T) -> Result<()> {
    s.write_all(&frame(msg)?).await?;
    s.flush().await?;
    Ok(())
}
pub fn directory() -> Result<PathBuf> {
    if let Some(p) = std::env::var_os("SWIFTFETCH_DATA_DIR") {
        let p = PathBuf::from(p);
        ensure!(p.is_absolute(), "Invalid profile");
        return Ok(p.join("browser-bridge"));
    }
    #[cfg(windows)]
    {
        Ok(dirs::data_local_dir()
            .context("No local data folder")?
            .join("SwiftFetch")
            .join("browser-bridge"))
    }
    #[cfg(unix)]
    {
        Ok(PathBuf::from("/tmp").join(format!("swiftfetch-bridge-{}", unsafe { libc::geteuid() })))
    }
}
fn private_dir(dir: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, MetadataExt};
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)?;
        let m = fs::symlink_metadata(dir)?;
        ensure!(
            m.is_dir() && m.uid() == unsafe { libc::geteuid() } && m.mode() & 0o077 == 0,
            "IPC folder must be private"
        );
    }
    #[cfg(windows)]
    fs::create_dir_all(dir)?;
    Ok(())
}
pub fn wake_lock(dir: &Path) -> Result<fs::File> {
    private_dir(dir)?;
    Ok(fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join("wake.lock"))?)
}
pub struct Server {
    endpoint: Endpoint,
    #[cfg(windows)]
    next: tokio::net::windows::named_pipe::NamedPipeServer,
    #[cfg(unix)]
    listener: tokio::net::UnixListener,
}
#[cfg(windows)]
fn token_sid_strings() -> (Option<String>, Option<String>, Vec<String>) {
    use std::ffi::c_void;
    const TOKEN_QUERY: u32 = 0x0008;
    const TOKEN_USER: u32 = 1;
    const TOKEN_RESTRICTED_SIDS: u32 = 11;
    const TOKEN_APPCONTAINER_SID: u32 = 31;
    #[repr(C)]
    struct SidAndAttributes {
        sid: *mut c_void,
        attributes: u32,
    }
    #[repr(C)]
    struct TokenUser {
        user: SidAndAttributes,
    }
    #[repr(C)]
    struct TokenGroups {
        group_count: u32,
        groups: [SidAndAttributes; 1],
    }
    #[repr(C)]
    struct TokenAppContainerInfo {
        token_app_container: *mut c_void,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentProcess() -> *mut c_void;
        fn CloseHandle(handle: *mut c_void) -> i32;
        fn LocalFree(p: *mut c_void) -> *mut c_void;
    }
    #[link(name = "advapi32")]
    extern "system" {
        fn OpenProcessToken(process: *mut c_void, access: u32, token: *mut *mut c_void) -> i32;
        fn GetTokenInformation(
            token: *mut c_void,
            info_class: u32,
            info: *mut c_void,
            len: u32,
            return_len: *mut u32,
        ) -> i32;
        fn ConvertSidToStringSidW(sid: *mut c_void, string_sid: *mut *mut u16) -> i32;
    }
    unsafe fn sid_to_string(sid: *mut c_void) -> Option<String> {
        if sid.is_null() {
            return None;
        }
        let mut wide: *mut u16 = std::ptr::null_mut();
        if ConvertSidToStringSidW(sid, &mut wide) == 0 || wide.is_null() {
            return None;
        }
        let mut len = 0;
        while *wide.add(len) != 0 {
            len += 1;
        }
        let s = String::from_utf16_lossy(std::slice::from_raw_parts(wide, len));
        LocalFree(wide.cast());
        Some(s)
    }

    let mut token: *mut c_void = std::ptr::null_mut();
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0
        || token.is_null()
    {
        return (None, None, Vec::new());
    }

    let mut user_sid = None;
    let mut need = 0_u32;
    unsafe { GetTokenInformation(token, TOKEN_USER, std::ptr::null_mut(), 0, &mut need) };
    if need > 0 {
        let mut buf = vec![0_u8; need as usize];
        if unsafe {
            GetTokenInformation(token, TOKEN_USER, buf.as_mut_ptr().cast(), need, &mut need)
        } != 0
        {
            let tu = unsafe { &*(buf.as_ptr().cast::<TokenUser>()) };
            user_sid = unsafe { sid_to_string(tu.user.sid) };
        }
    }

    let mut appcontainer_sid = None;
    let mut ac_need = 0_u32;
    unsafe {
        GetTokenInformation(
            token,
            TOKEN_APPCONTAINER_SID,
            std::ptr::null_mut(),
            0,
            &mut ac_need,
        )
    };
    if ac_need >= std::mem::size_of::<TokenAppContainerInfo>() as u32 {
        let mut buf = vec![0_u8; ac_need as usize];
        if unsafe {
            GetTokenInformation(
                token,
                TOKEN_APPCONTAINER_SID,
                buf.as_mut_ptr().cast(),
                ac_need,
                &mut ac_need,
            )
        } != 0
        {
            let tac = unsafe { &*(buf.as_ptr().cast::<TokenAppContainerInfo>()) };
            appcontainer_sid = unsafe { sid_to_string(tac.token_app_container) };
        }
    }

    let mut restricted = Vec::new();
    let mut r_need = 0_u32;
    unsafe {
        GetTokenInformation(
            token,
            TOKEN_RESTRICTED_SIDS,
            std::ptr::null_mut(),
            0,
            &mut r_need,
        )
    };
    if r_need > 0 {
        let mut buf = vec![0_u8; r_need as usize];
        if unsafe {
            GetTokenInformation(
                token,
                TOKEN_RESTRICTED_SIDS,
                buf.as_mut_ptr().cast(),
                r_need,
                &mut r_need,
            )
        } != 0
        {
            let tg = unsafe { &*(buf.as_ptr().cast::<TokenGroups>()) };
            let ptr = tg.groups.as_ptr();
            for i in 0..tg.group_count as usize {
                if let Some(s) = unsafe { sid_to_string((*ptr.add(i)).sid) } {
                    restricted.push(s);
                }
            }
        }
    }

    unsafe { CloseHandle(token) };
    (user_sid, appcontainer_sid, restricted)
}

#[cfg(windows)]
fn pipe_security_sddl() -> String {
    let (user_sid, appcontainer_sid, restricted) = token_sid_strings();
    let mut sddl = String::from("D:P");
    if let Some(sid) = user_sid {
        sddl.push_str(&format!("(A;;GA;;;{sid})"));
    } else {
        sddl.push_str("(A;;GA;;;CO)");
    }
    if let Some(ac_sid) = appcontainer_sid {
        sddl.push_str(&format!("(A;;GA;;;{ac_sid})"));
    }
    for rsid in restricted {
        sddl.push_str(&format!("(A;;GA;;;{rsid})"));
    }
    sddl.push_str("(A;;GA;;;OW)(A;;GA;;;SY)S:(ML;;NW;;;LW)");
    sddl
}

#[cfg(windows)]
fn per_user_pipe_tag() -> String {
    let (user_sid, _, _) = token_sid_strings();
    let raw = user_sid.unwrap_or_else(|| "user".to_string());
    let clean: String = raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    if clean.is_empty() {
        "user".to_string()
    } else {
        clean
    }
}

#[cfg(windows)]
fn pipe(address: &str) -> Result<tokio::net::windows::named_pipe::NamedPipeServer> {
    use std::ffi::c_void;
    #[repr(C)]
    struct Attributes {
        len: u32,
        descriptor: *mut c_void,
        inherit: i32,
    }
    #[link(name = "advapi32")]
    extern "system" {
        fn ConvertStringSecurityDescriptorToSecurityDescriptorW(
            s: *const u16,
            revision: u32,
            out: *mut *mut c_void,
            size: *mut u32,
        ) -> i32;
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn LocalFree(p: *mut c_void) -> *mut c_void;
    }
    let sddl = pipe_security_sddl();
    let acl: Vec<_> = sddl.encode_utf16().chain(Some(0)).collect();
    let mut descriptor = std::ptr::null_mut();
    if unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            acl.as_ptr(),
            1,
            &mut descriptor,
            std::ptr::null_mut(),
        )
    } == 0
    {
        return Err(std::io::Error::last_os_error().into());
    }
    let mut attr = Attributes {
        len: std::mem::size_of::<Attributes>() as u32,
        descriptor,
        inherit: 0,
    };
    let result = unsafe {
        tokio::net::windows::named_pipe::ServerOptions::new()
            .first_pipe_instance(false)
            .reject_remote_clients(false)
            .create_with_security_attributes_raw(address, (&mut attr as *mut Attributes).cast())
    };
    unsafe { LocalFree(descriptor) };
    result.with_context(|| format!("CreateNamedPipe({address})"))
}
impl Server {
    pub fn bind(dir: &Path) -> Result<Self> {
        private_dir(dir)?;
        let id = Uuid::new_v4().simple().to_string();
        #[cfg(unix)]
        let address = dir
            .join(format!("{}.sock", &id[..12]))
            .to_str()
            .context("Invalid socket path")?
            .to_owned();
        #[cfg(windows)]
        let address = format!(r"\\.\pipe\SignalField-{}-{id}", per_user_pipe_tag());
        let server = Self {
            #[cfg(windows)]
            next: pipe(&address)?,
            #[cfg(unix)]
            listener: tokio::net::UnixListener::bind(&address)?,
            endpoint: Endpoint {
                address,
                server: Uuid::new_v4().to_string(),
                client: Uuid::new_v4().to_string(),
            },
        };
        let temp = dir.join(format!(".{id}.tmp"));
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)?;
        f.write_all(&serde_json::to_vec(&server.endpoint)?)?;
        f.sync_all()?;
        drop(f);
        fs::rename(temp, dir.join("endpoint.json"))?;
        Ok(server)
    }
    pub async fn accept(&mut self) -> Result<(Channel, String, String)> {
        #[cfg(windows)]
        let connection = {
            self.next.connect().await?;
            let next = pipe(&self.endpoint.address)?;
            std::mem::replace(&mut self.next, next)
        };
        #[cfg(unix)]
        let connection = self.listener.accept().await?.0;
        Ok((
            Box::new(connection),
            self.endpoint.server.clone(),
            self.endpoint.client.clone(),
        ))
    }
}
#[cfg(unix)]
impl Drop for Server {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.endpoint.address);
    }
}
pub async fn receive(
    stream: &mut Channel,
    server: &str,
    client: &str,
) -> Result<(Offer, bool, bool)> {
    match receive_request(stream, server, client).await? {
        Request::Download(offer, owned, interactive) => Ok((offer, owned, interactive)),
        Request::Presence(_) => anyhow::bail!("Expected a download"),
    }
}

pub async fn receive_request(
    stream: &mut Channel,
    server: &str,
    client: &str,
) -> Result<Request> {
    tokio::time::timeout(Duration::from_secs(4), async {
        send(stream, &server).await?;
        let msg: Envelope = read(stream).await?;
        ensure!(msg.client == client, "Unknown IPC peer");
        ensure!(!msg.interactive || msg.owned, "Invalid handoff mode");
        if msg.presence {
            ensure!(msg.offer.is_none() && !msg.interactive && !msg.owned, "Invalid presence request");
            return Ok(Request::Presence(msg.browser.unwrap_or_default()));
        }
        let offer = msg.offer.context("Missing download")?;
        offer.validate()?;
        Ok(Request::Download(offer, msg.owned, msg.interactive))
    })
    .await?
}
pub async fn connect(dir: &Path, offer: &Offer, owned: bool, interactive: bool) -> Result<Channel> {
    open(dir, Some(offer), owned, interactive, None).await
}

pub async fn presence(dir: &Path, browser: Browser) -> Result<Channel> {
    open(dir, None, false, false, Some(browser)).await
}

pub async fn probe_live(dir: &Path) -> Result<()> {
    let ep_path = dir.join("endpoint.json");
    let raw = fs::read(&ep_path).with_context(|| format!("read endpoint {}", ep_path.display()))?;
    let endpoint: Endpoint = serde_json::from_slice(&raw)?;
    #[cfg(windows)]
    let mut stream: Channel = {
        ensure!(
            endpoint.address.starts_with(r"\\.\pipe\SignalField-")
                || endpoint.address.starts_with(r"\\.\pipe\SwiftFetch-Ice-"),
            "Invalid pipe"
        );
        let options = tokio::net::windows::named_pipe::ClientOptions::new();
        let pipe = tokio::time::timeout(Duration::from_millis(250), async {
            loop {
                match options.open(&endpoint.address) {
                    Err(error) if error.raw_os_error() == Some(231) => {
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                    result => break result,
                }
            }
        })
        .await
        .context("open pipe timeout")?
        .with_context(|| format!("open pipe {}", endpoint.address))?;
        Box::new(pipe)
    };
    #[cfg(unix)]
    let mut stream: Channel = {
        ensure!(
            Path::new(&endpoint.address).parent() == Some(dir),
            "Invalid socket"
        );
        Box::new(tokio::net::UnixStream::connect(&endpoint.address).await?)
    };
    let proof: String = tokio::time::timeout(Duration::from_millis(500), read(&mut stream))
        .await
        .context("handshake timeout")?
        .context("handshake read")?;
    ensure!(proof == endpoint.server, "Wrong desktop instance");
    Ok(())
}

async fn open(dir: &Path, offer: Option<&Offer>, owned: bool, interactive: bool, browser: Option<Browser>) -> Result<Channel> {
    let ep_path = dir.join("endpoint.json");
    let raw = fs::read(&ep_path).with_context(|| format!("read endpoint {}", ep_path.display()))?;
    let endpoint: Endpoint = serde_json::from_slice(&raw)?;
    #[cfg(windows)]
    let mut stream: Channel = {
        ensure!(
            endpoint.address.starts_with(r"\\.\pipe\SignalField-")
                || endpoint.address.starts_with(r"\\.\pipe\SwiftFetch-Ice-"),
            "Invalid pipe"
        );
        let options = tokio::net::windows::named_pipe::ClientOptions::new();
        let pipe = tokio::time::timeout(Duration::from_millis(500), async {
            loop {
                match options.open(&endpoint.address) {
                    Err(error) if error.raw_os_error() == Some(231) => {
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                    result => break result,
                }
            }
        })
        .await
        .context("open pipe timeout")?
        .with_context(|| format!("open pipe {}", endpoint.address))?;
        Box::new(pipe)
    };
    #[cfg(unix)]
    let mut stream: Channel = {
        ensure!(
            Path::new(&endpoint.address).parent() == Some(dir),
            "Invalid socket"
        );
        Box::new(tokio::net::UnixStream::connect(&endpoint.address).await?)
    };
    let proof: String = tokio::time::timeout(Duration::from_secs(2), read(&mut stream))
        .await
        .context("handshake timeout")?
        .context("handshake read")?;
    ensure!(proof == endpoint.server, "Wrong desktop instance");
    send(
        &mut stream,
        &Envelope {
            client: endpoint.client,
            offer: offer.cloned(),
            presence: offer.is_none(),
            browser,
            owned,
            interactive,
        },
    )
    .await
    .context("send envelope")?;
    Ok(stream)
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    #[test]
    fn windows_pipe_security_roundtrip() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let dir = std::env::temp_dir().join(format!("sf-ipc-ut-{}", Uuid::new_v4().simple()));
            let mut srv = Server::bind(&dir).expect("bind");
            let ep_raw = fs::read(dir.join("endpoint.json")).unwrap();
            let ep: Endpoint = serde_json::from_slice(&ep_raw).unwrap();
            let accept_task = tokio::spawn(async move { srv.accept().await });
            let options = tokio::net::windows::named_pipe::ClientOptions::new();
            let cli = options.open(&ep.address).expect("client open same proc");
            let _ = accept_task.await.unwrap().expect("accept");
            drop(cli);
            let _ = fs::remove_dir_all(&dir);
        });
    }
}
