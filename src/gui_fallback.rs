use std::io;

pub fn run() -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "the NetDog launcher is available on Windows only",
    ))
}
