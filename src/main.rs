use std::io::{BufRead, BufReader};
use std::process::{Command, ExitCode, Stdio};
use std::sync::mpsc;
use std::time::Duration;

/// The kernel prints this on the serial port once the shell is ready.
const READY_MARKER: &str = "BOOTSCOPE READY";
/// How long `--boot-test` waits for the marker before failing.
const BOOT_TEST_TIMEOUT: Duration = Duration::from_secs(120);
/// Size of the data disk image. An older, smaller one grows; its files stay.
const DISK_SIZE: u64 = 64 * 1024 * 1024;

fn main() -> ExitCode {
    let bios_path = env!("BIOS_PATH");
    let args: Vec<String> = std::env::args().skip(1).collect();
    let flag = |name: &str| args.iter().any(|arg| arg == name);

    println!("Booting BootScope from: {bios_path}");
    println!("Known-good kernel hash (computed at build time): {}", env!("KERNEL_HASH"));
    println!("Kernel file size: {} bytes", env!("KERNEL_SIZE"));

    let basic = |modern: bool| {
        let mut qemu = Command::new("qemu-system-x86_64");
        qemu.arg("-drive").arg(format!("format=raw,file={bios_path},if=ide,index=0"));
        if modern {
            // Devices made for virtual machines (kernel/src/virtio): a graphics card
            // with its own mouse pointer, and a pointer that knows its exact place.
            qemu.args(["-vga", "none", "-device", "virtio-vga,xres=1280,yres=720", "-device", "virtio-tablet-pci"]);
            // Internet: a network card behind a small router inside QEMU, which passes
            // our connections on to the real network. Nobody outside can reach us.
            qemu.args(["-netdev", "user,id=net0", "-device", "virtio-net-pci,netdev=net0,disable-legacy=on,romfile="]);
            // Real random numbers from this computer, for secure websites.
            qemu.args(["-device", "virtio-rng-pci,disable-legacy=on"]);
        }
        qemu.args(["-m", "512M", "-name", "BootScope"]);
        // Give the virtual clock chip your local time instead of UTC.
        qemu.args(["-rtc", "base=localtime"]);
        qemu
    };
    let mut qemu = basic(true);

    // `cargo run -- --boot-test`: boot without a window, wait until the kernel
    // reports that the shell is ready, then stop. Used by CI.
    if flag("--boot-test") {
        return boot_test(qemu);
    }

    let mut disk_args = Vec::new();
    // A second disk for the kernel's files, so they survive a reboot.
    // `--no-disk` starts without it (files then live in RAM only).
    if !flag("--no-disk") {
        let disk = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target").join("bootscope-disk.img");
        let file = std::fs::OpenOptions::new().write(true).create(true).truncate(false).open(&disk).expect("could not open the data disk image");
        let size = file.metadata().map(|m| m.len()).unwrap_or(0);
        if size < DISK_SIZE {
            file.set_len(DISK_SIZE).expect("could not size the data disk image");
            println!("{} data disk: {}", if size == 0 { "Created" } else { "Made more room on the" }, disk.display());
        }
        drop(file);
        disk_args = vec!["-drive".to_string(), format!("format=raw,file={},if=ide,index=1", disk.display())];
        qemu.args(&disk_args);
    }

    // `cargo run -- --accel`: let the real processor run the kernel instead of
    // emulating one. On Windows this needs the "Windows Hypervisor Platform"
    // feature. If it is not available, QEMU falls back to emulation.
    if flag("--accel") {
        let fast = if cfg!(windows) { "whpx,kernel-irqchip=off" } else if cfg!(target_os = "macos") { "hvf" } else { "kvm" };
        qemu.args(["-accel", fast, "-accel", "tcg"]);
    }

    // `cargo run -- --headless`: no window, serial log in this terminal.
    if flag("--headless") {
        qemu.args(["-display", "none", "-serial", "stdio"]);
    } else {
        println!("BootScope opens in its own window. Just move the mouse into it.");
        println!("(Ctrl+Alt+F switches full screen on and off.)");
        // SDL draws through the graphics card; other window types are the backup.
        let backends = Command::new("qemu-system-x86_64").args(["-display", "help"]).output()
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
        if backends.lines().any(|line| line.trim() == "sdl") {
            qemu.args(["-display", "sdl"]);
        }
        if flag("--serial") {
            qemu.args(["-serial", "stdio"]);
        }
    }

    // `cargo run -- --fullscreen` starts QEMU in full screen (for presenting).
    // Press Ctrl+Alt+F to leave full screen.
    if flag("--fullscreen") {
        qemu.arg("-full-screen");
    }

    let started = std::time::Instant::now();
    match qemu.status() {
        Ok(status) if !status.success() && started.elapsed() < Duration::from_secs(4) && !flag("--headless") => {
            // This QEMU does not know the modern devices or the window type.
            eprintln!("QEMU could not start with the fast graphics. Trying again with basic ones...");
            match basic(false).args(&disk_args).status() {
                Ok(status) if status.success() => ExitCode::SUCCESS,
                _ => ExitCode::FAILURE,
            }
        }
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
