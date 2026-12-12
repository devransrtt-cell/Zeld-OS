//! Build, QEMU runner, headless boot verification, and CI check automation for Zeld OS.

mod image;

use std::env;
use std::ffi::OsString;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

const UEFI_TARGET: &str = "x86_64-unknown-uefi";
const KERNEL_TARGET: &str = "x86_64-unknown-none";
const QEMU_SMP_CPUS: usize = 4;
const QEMU_TIMEOUT: Duration = Duration::from_secs(30);
const VBOX_TIMEOUT: Duration = Duration::from_secs(45);
const SERIAL_MARKER: &str = "ZELD_KERNEL_OK cpus=4";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Task {
    Build { release: bool },
    Run { release: bool },
    QemuTest { release: bool },
    VboxRun { release: bool },
    VboxTest { release: bool },
    Check,
    Help,
}

fn main() -> ExitCode {
    match parse_args(env::args().skip(1)) {
        Ok(task) => match dispatch(task) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("[xtask] ERROR: {err}");
                ExitCode::FAILURE
            }
        },
        Err(err) => {
            eprintln!("[xtask] {err}\n");
            print_usage();
            ExitCode::FAILURE
        }
    }
}

fn parse_args<I>(args: I) -> Result<Task, String>
where
    I: IntoIterator<Item = String>,
{
    let mut iter = args.into_iter();
    let Some(cmd) = iter.next() else {
        return Ok(Task::Help);
    };

    let release = match iter.next().as_deref() {
        None => false,
        Some("--release") => {
            if let Some(extra) = iter.next() {
                return Err(format!("unexpected argument `{extra}`"));
            }
            true
        }
        Some(other) => return Err(format!("unknown flag `{other}`")),
    };

    match cmd.as_str() {
        "build" => Ok(Task::Build { release }),
        "run" => Ok(Task::Run { release }),
        "qemu-test" => Ok(Task::QemuTest { release }),
        "vbox-run" => Ok(Task::VboxRun { release }),
        "vbox-test" => Ok(Task::VboxTest { release }),
        "check" if !release => Ok(Task::Check),
        "check" => Err("`check` does not take `--release`".to_owned()),
        "help" | "--help" | "-h" => Ok(Task::Help),
        other => Err(format!("unknown subcommand `{other}`")),
    }
}

fn print_usage() {
    println!(
        "Zeld OS xtask runner

USAGE:
    cargo xtask <COMMAND>

COMMANDS:
    build [--release]       Build zeld-boot (UEFI) and zeld-kernel, stage BOOTX64.EFI
    run [--release]         Build and boot Zeld OS interactively in QEMU + OVMF
    qemu-test [--release]   Headless QEMU boot test waiting for {SERIAL_MARKER} (30s timeout)
    vbox-run [--release]    Build GPT+FAT32 VDI and boot Zeld OS in VirtualBox GUI
    vbox-test [--release]   Headless VirtualBox UEFI boot test waiting for {SERIAL_MARKER} (45s timeout)
    check                   Run rustfmt, clippy (-D warnings), unit tests, and cargo-deny
    help                    Show this help message"
    );
}

fn dispatch(task: Task) -> Result<(), String> {
    let root = workspace_root()?;
    match task {
        Task::Build { release } => cmd_build(&root, release).map(|_| ()),
        Task::Run { release } => cmd_run(&root, release),
        Task::QemuTest { release } => cmd_qemu_test(&root, release),
        Task::VboxRun { release } => cmd_vbox_run(&root, release),
        Task::VboxTest { release } => cmd_vbox_test(&root, release),
        Task::Check => cmd_check(&root),
        Task::Help => {
            print_usage();
            Ok(())
        }
    }
}

fn workspace_root() -> Result<PathBuf, String> {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .map(Path::to_path_buf)
        .ok_or_else(|| "failed to resolve workspace root from CARGO_MANIFEST_DIR".to_owned())
}

fn cargo_bin() -> OsString {
    env::var_os("CARGO").unwrap_or_else(|| OsString::from("cargo"))
}

fn run_step(root: &Path, program: &OsString, args: &[&str], label: &str) -> Result<(), String> {
    println!("[xtask] {label}");
    let status = Command::new(program)
        .args(args)
        .current_dir(root)
        .status()
        .map_err(|err| format!("failed to launch `{}`: {err}", program.to_string_lossy()))?;
    if !status.success() {
        return Err(format!("{label} failed with exit status {status}"));
    }
    Ok(())
}

fn cmd_build(root: &Path, release: bool) -> Result<PathBuf, String> {
    let cargo = cargo_bin();
    let profile_dir = if release { "release" } else { "debug" };

    let mut boot_args = vec!["build", "-p", "zeld-boot", "--target", UEFI_TARGET];
    let mut kernel_args = vec!["build", "-p", "zeld-kernel", "--target", KERNEL_TARGET];
    if release {
        boot_args.push("--release");
        kernel_args.push("--release");
    }

    run_step(
        root,
        &cargo,
        &boot_args,
        "Building zeld-boot (x86_64-unknown-uefi)",
    )?;
    run_step(
        root,
        &cargo,
        &kernel_args,
        "Building zeld-kernel (x86_64-unknown-none)",
    )?;

    let efi_src = root
        .join("target")
        .join(UEFI_TARGET)
        .join(profile_dir)
        .join("zeld-boot.efi");
    if !efi_src.is_file() {
        return Err(format!(
            "expected UEFI binary not found at `{}`",
            efi_src.display()
        ));
    }

    let esp_root = root.join("target").join("esp");
    let boot_dir = esp_root.join("EFI").join("BOOT");
    fs::create_dir_all(&boot_dir)
        .map_err(|err| format!("failed to create `{}`: {err}", boot_dir.display()))?;

    let efi_dst = boot_dir.join("BOOTX64.EFI");
    fs::copy(&efi_src, &efi_dst).map_err(|err| {
        format!(
            "failed to copy `{}` to `{}`: {err}",
            efi_src.display(),
            efi_dst.display()
        )
    })?;
    println!("[xtask] Staged {}", efi_dst.display());

    let kernel_src = root
        .join("target")
        .join(KERNEL_TARGET)
        .join(profile_dir)
        .join("zeld-kernel");
    if !kernel_src.is_file() {
        return Err(format!(
            "expected kernel ELF binary not found at `{}`",
            kernel_src.display()
        ));
    }

    let zeld_dir = esp_root.join("EFI").join("ZELD");
    fs::create_dir_all(&zeld_dir)
        .map_err(|err| format!("failed to create `{}`: {err}", zeld_dir.display()))?;
    let kernel_dst = zeld_dir.join("KERNEL.ELF");
    fs::copy(&kernel_src, &kernel_dst).map_err(|err| {
        format!(
            "failed to copy `{}` to `{}`: {err}",
            kernel_src.display(),
            kernel_dst.display()
        )
    })?;
    verify_kernel_elf_header(&kernel_dst)?;
    println!("[xtask] Staged {}", kernel_dst.display());

    Ok(esp_root)
}

fn verify_kernel_elf_header(path: &Path) -> Result<(), String> {
    let bytes = fs::read(path)
        .map_err(|err| format!("failed to read `{}` for ELF check: {err}", path.display()))?;
    validate_elf64_static_x86_64(&bytes).map_err(|err| format!("{}: {err}", path.display()))
}

fn validate_elf64_static_x86_64(bytes: &[u8]) -> Result<(), String> {
    if bytes.len() < 64 {
        return Err("kernel ELF smaller than 64 bytes".to_owned());
    }
    if bytes[0..4] != [0x7F, b'E', b'L', b'F'] {
        return Err("invalid ELF magic".to_owned());
    }
    if bytes[4] != 2 || bytes[5] != 1 {
        return Err("expected 64-bit little-endian ELF".to_owned());
    }
    let e_type = u16::from_le_bytes([bytes[16], bytes[17]]);
    if e_type != 2 {
        return Err(format!("expected ET_EXEC (2), found e_type={e_type}"));
    }
    let e_machine = u16::from_le_bytes([bytes[18], bytes[19]]);
    if e_machine != 62 {
        return Err(format!(
            "expected EM_X86_64 (62), found e_machine={e_machine}"
        ));
    }
    Ok(())
}

fn cmd_run(root: &Path, release: bool) -> Result<(), String> {
    let esp_root = cmd_build(root, release)?;
    let qemu = find_qemu()?;
    let ovmf = find_ovmf(&qemu)?;

    println!("[xtask] Launching QEMU ({})", qemu.display());
    println!("[xtask] Using OVMF firmware ({})", ovmf.display());

    let pflash_arg = format!(
        "if=pflash,format=raw,readonly=on,file={}",
        ovmf.to_string_lossy()
    );
    let esp_arg = format!("format=raw,file=fat:rw:{}", esp_root.to_string_lossy());

    let mut cmd = Command::new(&qemu);
    prepend_dir_to_path(&mut cmd, qemu.parent());
    let status = cmd
        .args([
            "-machine",
            "q35",
            "-smp",
            "4",
            "-m",
            "256M",
            "-drive",
            &pflash_arg,
            "-drive",
            &esp_arg,
            "-serial",
            "stdio",
            "-no-reboot",
        ])
        .current_dir(root)
        .status()
        .map_err(|err| format!("failed to launch `{}`: {err}", qemu.display()))?;

    if !status.success() {
        return Err(format!("QEMU exited with status {status}"));
    }
    Ok(())
}

fn cmd_qemu_test(root: &Path, release: bool) -> Result<(), String> {
    let esp_root = cmd_build(root, release)?;
    let qemu = find_qemu()?;
    let ovmf = find_ovmf(&qemu)?;

    println!(
        "[xtask] Starting headless QEMU test (timeout: {}s)",
        QEMU_TIMEOUT.as_secs()
    );

    let pflash_arg = format!(
        "if=pflash,format=raw,readonly=on,file={}",
        ovmf.to_string_lossy()
    );
    let esp_arg = format!("format=raw,file=fat:rw:{}", esp_root.to_string_lossy());

    let mut cmd = Command::new(&qemu);
    prepend_dir_to_path(&mut cmd, qemu.parent());
    let mut child = cmd
        .args([
            "-display",
            "none",
            "-monitor",
            "none",
            "-serial",
            "stdio",
            "-no-reboot",
            "-machine",
            "q35",
            "-smp",
            "4",
            "-m",
            "256M",
            "-drive",
            &pflash_arg,
            "-drive",
            &esp_arg,
        ])
        .current_dir(root)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| format!("failed to spawn `{}`: {err}", qemu.display()))?;

    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "failed to capture QEMU stdout".to_owned())?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| "failed to capture QEMU stderr".to_owned())?;

    let (tx, rx) = mpsc::channel::<Vec<u8>>();
    thread::spawn(move || pump_stream(stdout, tx));

    let (err_tx, err_rx) = mpsc::channel::<Vec<u8>>();
    thread::spawn(move || pump_stream(stderr, err_tx));

    let mut matcher = KernelOkMatcher::new(QEMU_SMP_CPUS);
    let mut captured = String::new();
    let deadline = Instant::now() + QEMU_TIMEOUT;

    loop {
        let now = Instant::now();
        if now >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            let stderr_log = drain_bytes(&err_rx);
            return Err(format!(
                "timed out after {}s waiting for `{SERIAL_MARKER}` on COM1.\n--- serial ---\n{captured}\n--- stderr ---\n{stderr_log}",
                QEMU_TIMEOUT.as_secs()
            ));
        }

        let remaining = deadline.saturating_duration_since(now);
        match rx.recv_timeout(remaining.min(Duration::from_millis(100))) {
            Ok(chunk) => {
                let text = String::from_utf8_lossy(&chunk);
                captured.push_str(&text);
                if matcher.push(&chunk) {
                    let _ = child.kill();
                    let _ = child.wait();
                    println!("[xtask] qemu-test PASSED: observed `{SERIAL_MARKER}` on COM1");
                    return Ok(());
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if let Ok(Some(status)) = child.try_wait() {
                    let stderr_log = drain_bytes(&err_rx);
                    return Err(format!(
                        "QEMU exited early ({status}) before `{SERIAL_MARKER}` was received.\n--- serial ---\n{captured}\n--- stderr ---\n{stderr_log}"
                    ));
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                let status = child
                    .wait()
                    .map(|s| s.to_string())
                    .unwrap_or_else(|_| "unknown".to_owned());
                let stderr_log = drain_bytes(&err_rx);
                let cfg_hint = if status.contains("0xc0000409") {
                    "\nHint: Windows Control Flow Guard (CFG) can terminate QEMU TCG with 0xc0000409. Use `cargo xtask vbox-test` (VirtualBox) or add a CFG exception for qemu-system-x86_64.exe."
                } else {
                    ""
                };
                return Err(format!(
                    "QEMU serial stream closed (status {status}) without `{SERIAL_MARKER}`.{cfg_hint}\n--- serial ---\n{captured}\n--- stderr ---\n{stderr_log}"
                ));
            }
        }
    }
}

fn prepend_dir_to_path(cmd: &mut Command, dir: Option<&Path>) {
    let Some(dir) = dir else {
        return;
    };
    let mut paths = vec![dir.to_path_buf()];
    if let Some(existing) = env::var_os("PATH") {
        paths.extend(env::split_paths(&existing));
    }
    if let Ok(joined) = env::join_paths(paths) {
        cmd.env("PATH", joined);
    }
}

fn find_vboxmanage() -> Result<PathBuf, String> {
    if let Some(custom) = env::var_os("ZELD_VBOXMANAGE") {
        let p = PathBuf::from(&custom);
        if p.is_file() {
            return Ok(p);
        }
        return Err(format!(
            "ZELD_VBOXMANAGE points to `{}`, which does not exist",
            p.display()
        ));
    }

    let exe_name = if cfg!(windows) {
        "VBoxManage.exe"
    } else {
        "VBoxManage"
    };

    if let Some(path_var) = env::var_os("PATH") {
        for dir in env::split_paths(&path_var) {
            let candidate = dir.join(exe_name);
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
    }

    let candidates: &[&str] = if cfg!(windows) {
        &[
            r"C:\Program Files\Oracle\VirtualBox\VBoxManage.exe",
            r"C:\Program Files (x86)\Oracle\VirtualBox\VBoxManage.exe",
        ]
    } else {
        &["/usr/bin/VBoxManage", "/usr/local/bin/VBoxManage"]
    };

    for candidate in candidates {
        let p = PathBuf::from(candidate);
        if p.is_file() {
            return Ok(p);
        }
    }

    Err(format!(
        "VirtualBox (`{exe_name}`) was not found.\n\
         - Windows install: winget install Oracle.VirtualBox\n\
         - Or set ZELD_VBOXMANAGE=/path/to/{exe_name}"
    ))
}

fn run_vbox(vbox: &Path, args: &[&str]) -> Result<String, String> {
    let output = Command::new(vbox)
        .args(args)
        .output()
        .map_err(|err| format!("failed to launch `{}`: {err}", vbox.display()))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        return Err(format!(
            "VBoxManage {:?} failed ({}):\n{}\n{}",
            args,
            output.status,
            stdout.trim(),
            stderr.trim()
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn run_vbox_ignore(vbox: &Path, args: &[&str]) {
    let _ = Command::new(vbox)
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

fn cleanup_vbox_vm(vbox: &Path, vm_name: &str, vdi_path: &Path) {
    run_vbox_ignore(vbox, &["controlvm", vm_name, "poweroff"]);
    thread::sleep(Duration::from_millis(300));
    run_vbox_ignore(
        vbox,
        &[
            "storageattach",
            vm_name,
            "--storagectl",
            "SATA",
            "--port",
            "0",
            "--device",
            "0",
            "--medium",
            "none",
        ],
    );
    run_vbox_ignore(vbox, &["unregistervm", vm_name, "--delete"]);
    if let Some(vdi_str) = vdi_path.to_str() {
        run_vbox_ignore(vbox, &["closemedium", "disk", vdi_str, "--delete"]);
    }
    let _ = fs::remove_file(vdi_path);
}

fn prepare_vbox_vm(
    root: &Path,
    release: bool,
    vm_name: &str,
    serial_log: &Path,
) -> Result<(PathBuf, PathBuf), String> {
    let esp_root = cmd_build(root, release)?;
    let vbox = find_vboxmanage()?;

    let boot_efi = esp_root.join("EFI").join("BOOT").join("BOOTX64.EFI");
    let kernel_elf = esp_root.join("EFI").join("ZELD").join("KERNEL.ELF");
    let img_path = root.join("target").join("zeld.img");
    let vdi_path = root.join("target").join("zeld.vdi");

    println!(
        "[xtask] Building GPT + FAT32 ESP image ({})",
        img_path.display()
    );
    image::write_esp_disk_image(&boot_efi, &kernel_elf, &img_path)?;

    cleanup_vbox_vm(&vbox, vm_name, &vdi_path);
    let _ = fs::remove_file(serial_log);

    let img_str = img_path.to_string_lossy().into_owned();
    let vdi_str = vdi_path.to_string_lossy().into_owned();
    let log_str = serial_log.to_string_lossy().into_owned();

    println!(
        "[xtask] Converting raw image to VirtualBox VDI ({})",
        vdi_path.display()
    );
    run_vbox(
        &vbox,
        &["convertfromraw", &img_str, &vdi_str, "--format", "VDI"],
    )?;

    run_vbox(
        &vbox,
        &[
            "createvm",
            "--name",
            vm_name,
            "--ostype",
            "Other_64",
            "--register",
        ],
    )?;
    run_vbox(
        &vbox,
        &[
            "modifyvm",
            vm_name,
            "--firmware",
            "efi",
            "--cpus",
            "4",
            "--memory",
            "512",
            "--acpi",
            "on",
            "--ioapic",
            "on",
            "--apic",
            "on",
            "--chipset",
            "ich9",
            "--graphicscontroller",
            "vmsvga",
            "--uart1",
            "0x3F8",
            "4",
            "--uartmode1",
            "file",
            &log_str,
        ],
    )?;
    run_vbox(
        &vbox,
        &[
            "storagectl",
            vm_name,
            "--name",
            "SATA",
            "--add",
            "sata",
            "--controller",
            "IntelAhci",
            "--portcount",
            "1",
            "--bootable",
            "on",
        ],
    )?;
    run_vbox(
        &vbox,
        &[
            "storageattach",
            vm_name,
            "--storagectl",
            "SATA",
            "--port",
            "0",
            "--device",
            "0",
            "--type",
            "hdd",
            "--medium",
            &vdi_str,
        ],
    )?;

    Ok((vbox, vdi_path))
}

fn cmd_vbox_run(root: &Path, release: bool) -> Result<(), String> {
    let serial_log = root.join("target").join("vbox-run-serial.log");
    let (vbox, _vdi) = prepare_vbox_vm(root, release, "ZeldOS", &serial_log)?;
    println!("[xtask] Starting VirtualBox GUI VM `ZeldOS`...");
    println!("[xtask] COM1 serial log: {}", serial_log.display());
    run_vbox(&vbox, &["startvm", "ZeldOS", "--type", "gui"])?;
    Ok(())
}

fn cmd_vbox_test(root: &Path, release: bool) -> Result<(), String> {
    let serial_log = root.join("target").join("vbox-test-serial.log");
    let (vbox, _vdi) = prepare_vbox_vm(root, release, "ZeldTest", &serial_log)?;

    println!(
        "[xtask] Starting headless VirtualBox UEFI boot test (timeout: {}s)",
        VBOX_TIMEOUT.as_secs()
    );
    run_vbox(&vbox, &["startvm", "ZeldTest", "--type", "headless"])?;

    let mut matcher = KernelOkMatcher::new(QEMU_SMP_CPUS);
    let mut read_offset = 0usize;
    let mut captured = String::new();
    let deadline = Instant::now() + VBOX_TIMEOUT;

    loop {
        if let Ok(bytes) = fs::read(&serial_log)
            && bytes.len() > read_offset
        {
            let chunk = &bytes[read_offset..];
            read_offset = bytes.len();
            captured.push_str(&String::from_utf8_lossy(chunk));
            if matcher.push(chunk) {
                run_vbox_ignore(&vbox, &["controlvm", "ZeldTest", "poweroff"]);
                println!("[xtask] vbox-test PASSED: observed `{SERIAL_MARKER}` on COM1");
                println!("--- COM1 serial ---\n{captured}");
                return Ok(());
            }
        }

        if Instant::now() >= deadline {
            run_vbox_ignore(&vbox, &["controlvm", "ZeldTest", "poweroff"]);
            return Err(format!(
                "timed out after {}s waiting for `{SERIAL_MARKER}` on VirtualBox COM1.\n--- serial ---\n{captured}",
                VBOX_TIMEOUT.as_secs()
            ));
        }

        thread::sleep(Duration::from_millis(100));
    }
}

fn pump_stream<R: Read>(mut reader: R, tx: mpsc::Sender<Vec<u8>>) {
    let mut buf = [0u8; 1024];
    loop {
        match reader.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                if tx.send(buf[..n].to_vec()).is_err() {
                    break;
                }
            }
        }
    }
}

fn drain_bytes(rx: &mpsc::Receiver<Vec<u8>>) -> String {
    let mut out = String::new();
    while let Ok(chunk) = rx.try_recv() {
        out.push_str(&String::from_utf8_lossy(&chunk));
    }
    out
}

fn cmd_check(root: &Path) -> Result<(), String> {
    let cargo = cargo_bin();

    run_step(
        root,
        &cargo,
        &["fmt", "--all", "--", "--check"],
        "Checking formatting (cargo fmt)",
    )?;
    run_step(
        root,
        &cargo,
        &[
            "clippy",
            "--workspace",
            "--exclude",
            "zeld-boot",
            "--exclude",
            "zeld-kernel",
            "--all-targets",
            "--",
            "-D",
            "warnings",
        ],
        "Linting host workspace crates (clippy -D warnings)",
    )?;
    run_step(
        root,
        &cargo,
        &[
            "clippy",
            "-p",
            "zeld-boot",
            "--target",
            UEFI_TARGET,
            "--",
            "-D",
            "warnings",
        ],
        "Linting zeld-boot (x86_64-unknown-uefi)",
    )?;
    run_step(
        root,
        &cargo,
        &[
            "clippy",
            "-p",
            "zeld-kernel",
            "--target",
            KERNEL_TARGET,
            "--",
            "-D",
            "warnings",
        ],
        "Linting zeld-kernel (x86_64-unknown-none)",
    )?;
    run_step(root, &cargo, &["test", "--workspace"], "Running unit tests")?;

    let has_deny = Command::new(&cargo)
        .args(["deny", "--version"])
        .current_dir(root)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());

    if has_deny {
        run_step(
            root,
            &cargo,
            &["deny", "check"],
            "Auditing dependencies (cargo deny check)",
        )?;
    } else {
        println!(
            "[xtask] NOTE: cargo-deny is not installed; skipping `cargo deny check` (install with: cargo install cargo-deny)"
        );
    }

    println!("[xtask] All checks passed.");
    Ok(())
}

fn find_qemu() -> Result<PathBuf, String> {
    if let Some(custom) = env::var_os("ZELD_QEMU") {
        let p = PathBuf::from(&custom);
        if p.is_file() {
            return Ok(p);
        }
        return Err(format!(
            "ZELD_QEMU points to `{}`, which does not exist",
            p.display()
        ));
    }

    let exe_name = if cfg!(windows) {
        "qemu-system-x86_64.exe"
    } else {
        "qemu-system-x86_64"
    };

    if let Some(path_var) = env::var_os("PATH") {
        for dir in env::split_paths(&path_var) {
            let candidate = dir.join(exe_name);
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
    }

    let common_candidates: &[&str] = if cfg!(windows) {
        &[
            r"C:\msys64\ucrt64\bin\qemu-system-x86_64.exe",
            r"C:\msys64\mingw64\bin\qemu-system-x86_64.exe",
            r"C:\Program Files\qemu\qemu-system-x86_64.exe",
            r"C:\Program Files (x86)\qemu\qemu-system-x86_64.exe",
        ]
    } else {
        &[
            "/usr/bin/qemu-system-x86_64",
            "/usr/local/bin/qemu-system-x86_64",
            "/opt/homebrew/bin/qemu-system-x86_64",
        ]
    };

    for candidate in common_candidates {
        let p = PathBuf::from(candidate);
        if p.is_file() {
            return Ok(p);
        }
    }

    Err(format!(
        "QEMU (`{exe_name}`) was not found on PATH or in standard locations.\n\
         - Override path with ZELD_QEMU=/path/to/{exe_name}\n\
         - Windows install: winget install SoftwareFreedomConservancy.QEMU\n\
         - Linux (Debian/Ubuntu) install: sudo apt install qemu-system-x86 ovmf"
    ))
}

fn find_ovmf(qemu_path: &Path) -> Result<PathBuf, String> {
    if let Some(custom) = env::var_os("ZELD_OVMF").or_else(|| env::var_os("OVMF_PATH")) {
        let p = PathBuf::from(&custom);
        if p.is_file() {
            return Ok(p);
        }
        return Err(format!(
            "ZELD_OVMF / OVMF_PATH points to `{}`, which does not exist",
            p.display()
        ));
    }

    let mut candidates = Vec::new();
    if let Some(qemu_dir) = qemu_path.parent() {
        candidates.push(qemu_dir.join("share").join("edk2-x86_64-code.fd"));
        candidates.push(qemu_dir.join("share").join("OVMF_CODE.fd"));
        candidates.push(qemu_dir.join("share").join("OVMF.fd"));
        if let Some(prefix) = qemu_dir.parent() {
            candidates.push(
                prefix
                    .join("share")
                    .join("qemu")
                    .join("edk2-x86_64-code.fd"),
            );
            candidates.push(prefix.join("share").join("OVMF").join("OVMF_CODE.fd"));
        }
    }

    let static_paths: &[&str] = if cfg!(windows) {
        &[
            r"C:\Program Files\qemu\share\edk2-x86_64-code.fd",
            r"C:\Program Files\qemu\share\OVMF.fd",
            r"C:\Program Files\OVMF\OVMF_CODE.fd",
            r"C:\Program Files\OVMF\OVMF.fd",
        ]
    } else {
        &[
            "/usr/share/OVMF/OVMF_CODE_4M.fd",
            "/usr/share/OVMF/OVMF_CODE.fd",
            "/usr/share/OVMF/OVMF.fd",
            "/usr/share/edk2/x64/OVMF_CODE.4m.fd",
            "/usr/share/edk2/x64/OVMF_CODE.fd",
            "/usr/share/qemu/edk2-x86_64-code.fd",
            "/usr/share/qemu/OVMF.fd",
            "/opt/homebrew/share/qemu/edk2-x86_64-code.fd",
        ]
    };

    for path in static_paths {
        candidates.push(PathBuf::from(path));
    }

    for candidate in &candidates {
        if candidate.is_file() {
            return Ok(candidate.clone());
        }
    }

    Err(format!(
        "OVMF UEFI firmware image was not found.\n\
         Searched near `{}` and standard system paths.\n\
         - Override path with ZELD_OVMF=/path/to/OVMF_CODE.fd\n\
         - QEMU on Windows bundles `share\\edk2-x86_64-code.fd`; on Linux install `ovmf` (`edk2-ovmf`).",
        qemu_path.display()
    ))
}

struct KernelOkMatcher {
    prefix: Vec<u8>,
    buf: Vec<u8>,
}

impl KernelOkMatcher {
    fn new(expected_cpus: usize) -> Self {
        Self {
            prefix: format!("ZELD_KERNEL_OK cpus={expected_cpus}").into_bytes(),
            buf: Vec::new(),
        }
    }

    fn push(&mut self, chunk: &[u8]) -> bool {
        self.buf.extend_from_slice(chunk);
        while let Some(nl_pos) = self.buf.iter().position(|&b| b == b'\n') {
            let line = &self.buf[..nl_pos];
            let trimmed = line.strip_suffix(b"\r").unwrap_or(line);
            if trimmed == self.prefix.as_slice() {
                return true;
            }
            self.buf.drain(..=nl_pos);
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_xtask_commands() {
        assert_eq!(
            parse_args(["build".to_owned()]),
            Ok(Task::Build { release: false })
        );
        assert_eq!(
            parse_args(["build".to_owned(), "--release".to_owned()]),
            Ok(Task::Build { release: true })
        );
        assert_eq!(
            parse_args(["run".to_owned()]),
            Ok(Task::Run { release: false })
        );
        assert_eq!(
            parse_args(["qemu-test".to_owned()]),
            Ok(Task::QemuTest { release: false })
        );
        assert_eq!(
            parse_args(["vbox-run".to_owned()]),
            Ok(Task::VboxRun { release: false })
        );
        assert_eq!(
            parse_args(["vbox-test".to_owned()]),
            Ok(Task::VboxTest { release: false })
        );
        assert_eq!(parse_args(["check".to_owned()]), Ok(Task::Check));
        assert!(parse_args(["check".to_owned(), "--release".to_owned()]).is_err());
        assert!(parse_args(["bogus".to_owned()]).is_err());
    }

    #[test]
    fn marker_matcher_handles_split_serial_chunks() {
        let mut matcher = KernelOkMatcher::new(4);
        assert!(!matcher.push(b"[zeld-kernel] booting...\r\nZELD_KERNEL_"));
        assert!(!matcher.push(b"OK cpus=4"));
        assert!(matcher.push(b"\r\n"));

        let mut wrong_cpus = KernelOkMatcher::new(4);
        assert!(!wrong_cpus.push(b"ZELD_KERNEL_OK cpus=1\r\n"));
        assert!(!wrong_cpus.push(b"ZELD_KERNEL_OK cpus=40\r\n"));
    }

    #[test]
    fn verify_path_helper_rejects_empty_io() {
        let empty = std::io::Cursor::new(Vec::<u8>::new());
        let (tx, rx) = mpsc::channel();
        pump_stream(empty, tx);
        assert_eq!(drain_bytes(&rx), "");
    }

    #[test]
    fn validates_static_x86_64_elf_header() {
        let mut hdr = vec![0u8; 64];
        hdr[0..4].copy_from_slice(&[0x7F, b'E', b'L', b'F']);
        hdr[4] = 2;
        hdr[5] = 1;
        hdr[16..18].copy_from_slice(&2u16.to_le_bytes());
        hdr[18..20].copy_from_slice(&62u16.to_le_bytes());
        assert!(validate_elf64_static_x86_64(&hdr).is_ok());

        hdr[16..18].copy_from_slice(&3u16.to_le_bytes());
        assert!(validate_elf64_static_x86_64(&hdr).is_err());
    }
}
