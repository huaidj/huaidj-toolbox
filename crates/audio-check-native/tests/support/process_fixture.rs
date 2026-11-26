use std::{
    io::{self, Write},
    process::Command,
    time::Duration,
};
fn main() {
    let a: Vec<String> = std::env::args().collect();
    match a.get(1).map(String::as_str) {
        Some("echo") => {
            println!("probe-ok");
            eprintln!("diagnostic");
        }
        Some("exit3") => std::process::exit(3),
        Some("stream-finite") => {
            for _ in 0..3 {
                io::stdout().write_all(&[b'x'; 8192]).unwrap();
            }
            eprintln!("stream-eof");
        }
        Some("stream-hang") => {
            io::stdout().write_all(&[b'x'; 8192]).unwrap();
            io::stdout().flush().unwrap();
            std::thread::sleep(Duration::from_secs(30));
        }
        Some("overflow") => loop {
            if io::stdout().write_all(&[b'x'; 8192]).is_err() {
                break;
            }
        },
        Some("spawn-hang") => {
            let mut p = Command::new(std::env::current_exe().unwrap())
                .arg("hang")
                .spawn()
                .unwrap();
            std::fs::write(&a[2], p.id().to_string()).unwrap();
            std::thread::sleep(Duration::from_secs(30));
            let _ = p.wait();
        }
        _ => std::thread::sleep(Duration::from_secs(30)),
    }
}
