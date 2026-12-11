//! `zenpie` 统一可执行文件子系统与 CLI 控制台输出回归测试。

use std::process::{Command, Stdio};

fn zenpie_bin() -> &'static str {
    env!("CARGO_BIN_EXE_zenpie")
}

#[cfg(windows)]
fn pe_subsystem(bytes: &[u8]) -> u16 {
    assert!(bytes.len() > 0x40, "PE 文件过短");
    assert_eq!(&bytes[0..2], b"MZ", "缺少 DOS MZ 头");
    let pe_offset = u32::from_le_bytes(bytes[0x3c..0x40].try_into().expect("e_lfanew")) as usize;
    assert!(
        bytes.len() >= pe_offset + 4 + 20 + 70,
        "PE Optional Header 截断"
    );
    assert_eq!(
        &bytes[pe_offset..pe_offset + 4],
        b"PE\0\0",
        "缺少 PE\\0\\0 签名"
    );
    let opt_offset = pe_offset + 4 + 20;
    let magic = u16::from_le_bytes(bytes[opt_offset..opt_offset + 2].try_into().expect("magic"));
    assert!(
        magic == 0x010b || magic == 0x020b,
        "不支持的 PE Optional Header magic: 0x{magic:04x}"
    );
    // Optional Header 偏移 68 处为 Subsystem 字段（PE32 与 PE32+ 一致）
    u16::from_le_bytes(
        bytes[opt_offset + 68..opt_offset + 70]
            .try_into()
            .expect("subsystem"),
    )
}

#[cfg(all(windows, feature = "gui"))]
#[test]
fn gui_binary_uses_windows_gui_subsystem() {
    const IMAGE_SUBSYSTEM_WINDOWS_GUI: u16 = 2;
    let bytes = std::fs::read(zenpie_bin()).expect("读取 zenpie.exe");
    let subsystem = pe_subsystem(&bytes);
    assert_eq!(
        subsystem, IMAGE_SUBSYSTEM_WINDOWS_GUI,
        "启用 gui 特性的 zenpie.exe 必须使用 WINDOWS_GUI (2) 子系统以避免启动时弹出黑色控制台窗口，实际为 {subsystem}"
    );
}

#[cfg(all(windows, not(feature = "gui")))]
#[test]
fn headless_binary_uses_windows_console_subsystem() {
    const IMAGE_SUBSYSTEM_WINDOWS_CUI: u16 = 3;
    let bytes = std::fs::read(zenpie_bin()).expect("读取无头 zenpie.exe");
    let subsystem = pe_subsystem(&bytes);
    assert_eq!(
        subsystem, IMAGE_SUBSYSTEM_WINDOWS_CUI,
        "无头构建的 zenpie.exe 必须使用 WINDOWS_CUI (3) 控制台子系统，实际为 {subsystem}"
    );
}

#[test]
fn cli_version_and_help_write_to_captured_stdout() {
    for flag in ["--version", "-V"] {
        let mut cmd = Command::new(zenpie_bin());
        cmd.arg(flag);
        zenpie_x::process::configure_no_window(&mut cmd);
        let out = cmd.output().expect("运行 zenpie --version");
        assert!(out.status.success(), "{flag} 应当退出码 0");
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            stdout.contains(&format!("zenpie {}", env!("CARGO_PKG_VERSION"))),
            "{flag} stdout 不符合预期：{stdout:?}"
        );
    }

    for flag in ["--help", "-h"] {
        let mut cmd = Command::new(zenpie_bin());
        cmd.arg(flag);
        zenpie_x::process::configure_no_window(&mut cmd);
        let out = cmd.output().expect("运行 zenpie --help");
        assert!(out.status.success(), "{flag} 应当退出码 0");
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            stdout.contains("zenpie") && stdout.contains("--gui") && stdout.contains("serve"),
            "{flag} stdout 缺少用法说明：{stdout:?}"
        );
    }
}

#[test]
fn cli_error_preserves_redirected_stderr_file() {
    let tmp = tempfile::tempdir().expect("tempdir");

    for (label, inherit_stdout) in [("stdout-null", false), ("stdout-inherit", true)] {
        let log_path = tmp.path().join(format!("stderr-{label}.log"));
        let log_file = std::fs::File::create(&log_path).expect("创建 stderr 日志文件");

        // 模拟 desktop-smoke.ps1（仅重定向 stderr 到文件，stdout 保持继承或丢弃）
        let mut cmd = Command::new(zenpie_bin());
        cmd.arg("--definitely-invalid-flag")
            .stdin(Stdio::null())
            .stdout(if inherit_stdout {
                Stdio::inherit()
            } else {
                Stdio::null()
            })
            .stderr(Stdio::from(log_file));
        let status = cmd.status().expect("运行非法参数");
        assert!(!status.success(), "{label} 非法参数应返回非零退出码");

        let stderr = std::fs::read_to_string(&log_path).expect("读取 stderr 日志");
        assert!(
            stderr.contains("--definitely-invalid-flag"),
            "{label}: AttachConsole 不得覆盖已重定向的 stderr 文件句柄，实际内容：{stderr:?}"
        );
    }
}
