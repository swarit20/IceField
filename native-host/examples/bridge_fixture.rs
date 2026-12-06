//! Test peer for the native-host process integration test. Uses an isolated profile.
use anyhow::{Context, Result};
use std::{env, fs, path::PathBuf};
use swiftfetch_bridge::{ipc, Reply, Status};
fn main() -> Result<()> {
    let dir = PathBuf::from(env::var_os("SWIFTFETCH_DATA_DIR").context("Test profile required")?);
    anyhow::ensure!(
        env::args().nth(1).as_deref() == Some("--browser-wake"),
        "Expected desktop wake flag"
    );
    if dir.join("exit-before-listen").exists() {
        return Ok(());
    }
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let mut server = ipc::Server::bind(&ipc::directory()?)?;
            use std::io::Write;
            writeln!(
                std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(dir.join("launches"))?,
                "{}",
                std::process::id()
            )?;
            fs::write(dir.join("fixture.pid"), std::process::id().to_string())?;
            loop {
                let (mut channel, server, client) = server.accept().await?;
                tokio::spawn(async move {
                    let (offer, owned, interactive) =
                        ipc::receive(&mut channel, &server, &client).await?;
                    if interactive {
                        ipc::send(&mut channel, &Reply::new(Status::Ready)).await?;
                        if offer.filename == "session.zip" {
                            loop {
                                ipc::send(&mut channel, &Reply::new(Status::Browser)).await?;
                                let ack: Reply = ipc::read(&mut channel).await?;
                                if ack.ok && ack.status == Status::Claimed {
                                    break;
                                }
                                anyhow::ensure!(
                                    ack.status == Status::Unavailable && ack.error.is_some()
                                );
                            }
                        }
                        return ipc::send(&mut channel, &Reply::new(Status::Claimed)).await;
                    }
                    if owned {
                        return ipc::send(&mut channel, &Reply::new(Status::Opened)).await;
                    }
                    ipc::send(&mut channel, &Reply::new(Status::Presented)).await?;
                    if offer.filename == "hold.zip" {
                        use tokio::io::AsyncReadExt;
                        let closed = channel.read(&mut [0; 1]).await?;
                        anyhow::ensure!(closed == 0);
                        return Ok(());
                    }
                    let status = match offer.filename.as_str() {
                        "queue.zip" => Status::Claimed,
                        "cancel.zip" => Status::Cancelled,
                        _ => Status::Browser,
                    };
                    ipc::send(&mut channel, &Reply::new(status)).await
                });
            }
        })
}
