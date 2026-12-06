#![cfg_attr(windows, windows_subsystem = "windows")]
use anyhow::{ensure, Context, Result};
use std::{
    io,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};
use swiftfetch_bridge::{
    ipc, read_frame, write_frame, Action, Reply, Request, Status, CHROMIUM_ALLOWED_ORIGINS, FIREFOX_ID,
};

fn desktop(host: &Path) -> Result<PathBuf> {
    let dir = host.parent().context("Missing program directory")?;
    #[cfg(windows)]
    let names = ["SignalField.exe", "SwiftFetch.exe", "SwiftFetch-Ice.exe"];
    #[cfg(target_os = "macos")]
    let names = [
        "../MacOS/SignalField", "SignalField", "SignalField.app/Contents/MacOS/SignalField",
        "SignalField.app/Contents/MacOS/swiftfetch",
        "swiftfetch",
        "SignalField Ice.app/Contents/MacOS/swiftfetch-ice",
        "swiftfetch-ice",
    ];
    #[cfg(all(unix, not(target_os = "macos")))]
    let names = ["swiftfetch", "swiftfetch-ice"];
    names
        .iter()
        .map(|n| dir.join(n))
        .find(|p| p.is_file())
        .context("Keep the host beside the desktop app")
}
fn wake(host: &Path) -> Result<()> {
    let app = desktop(host)?;
    let mut cmd = Command::new(app);
    cmd.arg("--browser-wake")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // The browser owns these pipes. Inheriting even an unused write handle
        // keeps the native port alive after this process exits.
        #[link(name = "kernel32")]
        extern "system" {
            fn GetStdHandle(which: u32) -> *mut std::ffi::c_void;
            fn SetHandleInformation(handle: *mut std::ffi::c_void, mask: u32, flags: u32) -> i32;
        }
        for which in [-10_i32, -11, -12] {
            let h = unsafe { GetStdHandle(which as u32) };
            if !h.is_null() && h as isize != -1 {
                ensure!(
                    unsafe { SetHandleInformation(h, 1, 0) } != 0,
                    "Cannot isolate browser streams"
                );
            }
        }
        const DETACHED_PROCESS: u32 = 0x00000008;
        const CREATE_NO_WINDOW: u32 = 0x08000000;
        cmd.creation_flags(DETACHED_PROCESS | CREATE_NO_WINDOW);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    cmd.spawn().context("Desktop app could not be started")?;
    Ok(())
}
async fn run(
    request: Request,
    mut acknowledgements: Option<tokio::sync::mpsc::Receiver<Reply>>,
) -> Result<()> {
    ensure!(request.version == 1, "Unsupported browser protocol");
    let interactive = matches!(request.action, Action::Capture { .. });
    let passive = matches!(request.action, Action::Capture { passive: true, .. });
    let (offer, owned) = match request.action {
        Action::Presence { browser } => {
            use tokio::io::AsyncReadExt;
            let dir = ipc::directory()?;
            // Stay attached to Chrome, without starting the desktop just for status.
            let mut misses = 0u32;
            loop {
                if let Ok(mut stream) = ipc::presence(&dir, browser).await {
                    misses = 0;
                    write_frame(&mut io::stdout().lock(), &Reply::new(Status::Ready))?;
                    let mut byte = [0; 1];
                    let _ = stream.read(&mut byte).await;
                    write_frame(&mut io::stdout().lock(), &Reply::failure("Desktop disconnected"))?;
                } else {
                    misses = misses.saturating_add(1);
                }
                let delay = if misses <= 10 {
                    Duration::from_secs(1)
                } else {
                    Duration::from_millis(2500)
                };
                tokio::time::sleep(delay).await;
            }
        }
        Action::Ping | Action::Check => {
            let host = std::env::current_exe()?;
            desktop(&host)?;
            #[cfg(windows)]
            if matches!(request.action, Action::Check) {
                swiftfetch_bridge::register::verify_windows_registration(
                    &host,
                    std::env::args().nth(2).as_deref() == Some(FIREFOX_ID),
                )?;
            }
            let status = if matches!(request.action, Action::Check) {
                let live = match ipc::directory() {
                    Ok(dir) => ipc::probe_live(&dir).await.is_ok(),
                    Err(_) => false,
                };
                if live {
                    Status::Ready
                } else {
                    Status::Installed
                }
            } else {
                Status::Installed
            };
            return write_frame(&mut io::stdout().lock(), &Reply::new(status));
        }
        Action::Download { offer } => (offer, false),
        Action::Intercept { offer } | Action::Capture { offer, .. } => (offer, true),
    };
    offer.validate()?;
    let dir = ipc::directory()?;
    let mut stream = match ipc::connect(&dir, &offer, owned, interactive).await {
        Ok(s) => s,
        Err(error) if passive => return Err(error.context("Desktop disconnected")),
        Err(mut last) => {
            let lock = ipc::wake_lock(&dir)?;
            let mut spawned = false;
            tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    if !spawned {
                        match lock.try_lock() {
                            Ok(()) => {
                                if let Ok(s) = ipc::connect(&dir, &offer, owned, interactive).await
                                {
                                    return Ok::<_, anyhow::Error>(s);
                                }
                                wake(&std::env::current_exe()?)?;
                                spawned = true;
                            }
                            Err(std::fs::TryLockError::WouldBlock) => {}
                            Err(std::fs::TryLockError::Error(e)) => return Err(e.into()),
                        }
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    match ipc::connect(&dir, &offer, owned, interactive).await {
                        Ok(s) => return Ok(s),
                        Err(e) => last = e,
                    }
                }
            })
            .await
            .map_err(|_| {
                anyhow::anyhow!(
                    "SignalField did not open its local connection within 5 seconds: {last:#}"
                )
            })??
        }
    };
    let mut first = true;
    loop {
        let reply: Reply = if first {
            tokio::time::timeout(Duration::from_secs(20), ipc::read(&mut stream))
                .await.context("Connected to SignalField, but its download window did not confirm opening within 20 seconds")?
                .context("The desktop connection closed before a window reply arrived")?
        } else {
            ipc::read(&mut stream).await?
        };
        ensure!(reply.version == 1, "Unsupported desktop protocol");
        if (owned && reply.status == Status::Presented)
            || (interactive && reply.status == Status::Opened)
        {
            anyhow::bail!("An older SignalField desktop is running. Quit it from the tray and open the updated version.");
        }
        write_frame(&mut io::stdout().lock(), &reply)?;
        if interactive && reply.status == Status::Browser {
            let receiver = acknowledgements
                .as_mut()
                .context("Missing browser connection")?;
            let ack = tokio::time::timeout(Duration::from_secs(15), receiver.recv())
                .await
                .context("Browser download confirmation timed out")?
                .context("Browser disconnected")?;
            ensure!(
                ack.version == 1
                    && matches!(ack.status, Status::Claimed | Status::Unavailable)
                    && ack.ok == (ack.status == Status::Claimed),
                "Invalid browser acknowledgement"
            );
            ipc::send(&mut stream, &ack).await?;
            first = false;
            continue;
        }
        if reply.status.terminal() {
            return Ok(());
        }
        first = false;
    }
}
async fn serve(request: Request) -> Result<()> {
    let interactive = matches!(request.action, Action::Capture { .. });
    if !interactive && !matches!(request.action, Action::Download { .. } | Action::Presence { .. }) {
        return run(request, None).await;
    }
    // connectNative keeps stdin open until the browser releases this one-off offer.
    // Stop waiting on the desktop immediately if the tab/extension goes away.
    let (acknowledge, acknowledgements) = tokio::sync::mpsc::channel(1);
    let transfer = tokio::spawn(run(request, Some(acknowledgements)));
    let abort = transfer.abort_handle();
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        use std::io::Read;
        let mut input = io::stdin().lock();
        if interactive {
            while let Ok(reply) = read_frame(&mut input) {
                if acknowledge.blocking_send(reply).is_err() {
                    break;
                }
            }
        } else {
            let _ = input.read(&mut [0; 1]);
        }
        let _ = tx.send(());
    });
    tokio::spawn(async move {
        if rx.await.is_ok() {
            abort.abort();
        }
    });
    match transfer.await {
        Err(e) if e.is_cancelled() => Ok(()),
        result => result?,
    }
}
fn binary_stdio() -> Result<()> {
    #[cfg(windows)]
    {
        #[link(name = "ucrt")]
        extern "C" {
            fn _setmode(fd: i32, mode: i32) -> i32;
        }
        for fd in [0, 1] {
            ensure!(
                unsafe { _setmode(fd, 0x8000) } != -1,
                "Binary standard streams unavailable"
            )
        }
    }
    Ok(())
}
fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    #[cfg(windows)]
    if args.as_slice() == ["--write-manifests"] {
        let result = std::env::current_exe().map_err(anyhow::Error::from).and_then(|host| swiftfetch_bridge::register::write_installed_manifests(&host));
        if let Err(e) = result { eprintln!("{e:#}"); std::process::exit(1); }
        return;
    }
    if args.as_slice() == ["--uninstall"] {
        if let Err(error)=std::env::current_exe().map_err(anyhow::Error::from).and_then(|host|swiftfetch_bridge::register::uninstall(&host)){eprintln!("{error}");std::process::exit(1);}
        return;
    }
    if args.as_slice() == ["--register"] {
        let result = std::env::current_exe()
            .map_err(anyhow::Error::from)
            .and_then(|host| {
                desktop(&host)?;
                swiftfetch_bridge::register::install(&host)
            });
        match result {
            Ok(()) => eprintln!("SignalField browser connection registered for this user."),
            Err(e) => {
                eprintln!("Registration failed: {e:#}");
                std::process::exit(1)
            }
        }
        return;
    }
    let fail = |reason: String| {
        eprintln!("SignalField native host: {reason}");
        let _ = write_frame(&mut io::stdout().lock(), &Reply::failure(reason));
    };
    if let Err(err) = binary_stdio() {
        fail(format!("{err:#}"));
        std::process::exit(2)
    }
    let chromium_ok = args
        .first()
        .is_some_and(|origin| CHROMIUM_ALLOWED_ORIGINS.contains(&origin.as_str()));
    if !(chromium_ok || args.get(1).is_some_and(|v| v == FIREFOX_ID)) {
        fail("Unrecognized browser extension identity".into());
        std::process::exit(2)
    }
    let request = read_frame(&mut io::stdin().lock());
    let result = request.and_then(|r| {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
            .block_on(serve(r))
    });
    if let Err(err) = result {
        fail(format!("{err:#}"));
    }
}
