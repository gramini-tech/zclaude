//! Inside a task's container, which has no network: a port on its own loopback that leads to the one mounted socket.
//! `rustc -O -C target-feature=+crt-static --target x86_64-unknown-linux-musl relay.rs`, then `relay PORT SOCKET`.
use std::io;
use std::net::{Shutdown, TcpListener, TcpStream};
use std::os::unix::net::UnixStream;
use std::thread;

fn lead(near: TcpStream, socket: &str) -> io::Result<()> {
    let far = UnixStream::connect(socket)?;
    let (mut from_near, mut to_far) = (near.try_clone()?, far.try_clone()?);
    let (mut from_far, mut to_near) = (far, near);
    thread::spawn(move || {
        let _ = io::copy(&mut from_near, &mut to_far);
        let _ = to_far.shutdown(Shutdown::Write);
    });
    io::copy(&mut from_far, &mut to_near)?;
    to_near.shutdown(Shutdown::Both)
}

fn main() -> io::Result<()> {
    let mut args = std::env::args().skip(1);
    let (Some(port), Some(socket)) = (args.next(), args.next()) else {
        return Err(io::Error::other("relay PORT SOCKET"));
    };
    for near in TcpListener::bind(format!("127.0.0.1:{port}"))?.incoming() {
        let (near, socket) = (near?, socket.clone());
        thread::spawn(move || lead(near, &socket));
    }
    Ok(())
}
