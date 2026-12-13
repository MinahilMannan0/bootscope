use std::io::{BufRead, BufReader};
use std::process::{Command, ExitCode, Stdio};
use std::sync::mpsc;
use std::time::Duration;

/// The kernel prints this on the serial port once the shell is ready.
const READY_MARKER: &str = "BOOTSCOPE READY";
/// How long `--boot-test` waits for the marker before failing.
const BOOT_TEST_TIMEOUT: Duration = Duration::from_secs(120);
/// Size of the data disk image created on first run.
const DISK_SIZE: u64 = 8 * 1024 * 1024;

fn main() -> ExitCode {
    let bios_path = env!("BIOS_PATH");
    let args: Vec<String> = std::env::args().skip(1).collect();
    let flag = |name: &str| args.iter().any(|arg| arg == name);

    println!("Booting BootScope from: {bios_path}");
    println!("Known-good kernel hash (computed at build time): {}", env!("KERNEL_HASH"));
    println!("Kernel file size: {} bytes", env!("KERNEL_SIZE"));

    let mut qemu = Command::new("qemu-system-x86_64");
    qemu.arg("-drive")
        .arg(format!("format=raw,file={bios_path},if=ide,index=0"))
        // Give the virtual clock chip your local time instead of UTC.
        .arg("-rtc")
        .arg("base=localtime");

    // `cargo run -- --boot-test`: boot without a window, wait until the kernel
    // reports that the shell is ready, then stop. Used by CI.
    if flag("--boot-test") {
        return boot_test(qemu);
    }

    // A second disk for the kernel's files, so they survive a reboot.
    // `--no-disk` starts without it (files then live in RAM only).
    if !flag("--no-disk") {
        let disk = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target").join("bootscope-disk.img");
        if !disk.exists() {
            let file = std::fs::File::create(&disk).expect("could not create the data disk image");
            file.set_len(DISK_SIZE).expect("could not size the data disk image");
            println!("Created data disk: {}", disk.display());
        }
        qemu.arg("-drive").arg(format!("format=raw,file={},if=ide,index=1", disk.display()));
    }

    // `cargo run -- --headless`: no window, serial log in this terminal.
    if flag("--headless") {
        qemu.args(["-display", "none", "-serial", "stdio"]);
    } else {
        println!("BootScope opens in the QEMU window. Click inside it to use the mouse and keyboard.");
        println!("(Ctrl+Alt+G releases the mouse. Add -- --serial to also see the serial log here.)");
        if flag("--serial") {
            qemu.args(["-serial", "stdio"]);
        }
    }

    // `cargo run -- --fullscreen` starts QEMU in full screen (for presenting).
    // Press Ctrl+Alt+F to leave full screen.
    if flag("--fullscreen") {
        qemu.arg("-full-screen");
    }

    match qemu.status() {
        Ok(_) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("could not start QEMU: {err}");
            ExitCode::FAILURE
        }
    }
}

fn boot_test(mut qemu: Command) -> ExitCode {
    qemu.args(["-display", "none", "-serial", "stdio", "-no-reboot"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped());
    let mut child = match qemu.spawn() {
        Ok(child) => child,
        Err(err) => {
            eprintln!("could not start QEMU: {err}");
            return ExitCode::FAILURE;
        }
    };

    // Read serial lines on a thread so we can apply a timeout.
    let stdout = child.stdout.take().expect("piped stdout");
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });

    let deadline = std::time::Instant::now() + BOOT_TEST_TIMEOUT;
    let result = loop {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        match rx.recv_timeout(left) {
            Ok(line) => {
                let line = line.trim_end();
                println!("serial | {line}");
                if line.contains(READY_MARKER) {
                    break Ok(());
                }
                if line.contains("KERNEL PANIC") {
                    break Err("kernel panicked during boot");
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => break Err("timed out waiting for the shell"),
            Err(mpsc::RecvTimeoutError::Disconnected) => break Err("QEMU exited before the shell was ready"),
        }
    };
    let _ = child.kill();
    let _ = child.wait();

    match result {
        Ok(()) => {
            println!("BOOT TEST PASSED");
            ExitCode::SUCCESS
        }
        Err(reason) => {
            eprintln!("BOOT TEST FAILED: {reason}");
            ExitCode::FAILURE
        }
    }
}
