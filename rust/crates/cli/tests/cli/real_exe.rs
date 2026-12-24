//! 真的啟動建好的 exe，檢查主控台的接法。只跑 `--help` 與 `notices`：`status` 會讀使用者的 cache.db。

use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Read};
use std::process::{Command, Output, Stdio};

use iigy_core::embedded_notices;

fn cli(argument: impl AsRef<OsStr>) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_IsItGreenYet-cli"));
    command.arg(argument).stdin(Stdio::null()).stderr(Stdio::piped());
    command
}

/// 檔案總管的「內容 > 詳細資料」與發版的檢查（tools/check-release-exes.ps1）看的欄位，和 C# 版的 exe 相同。
#[test]
fn exe帶著版本資訊() {
    let utf16 = |text: &str| text.encode_utf16().flat_map(u16::to_le_bytes).collect::<Vec<u8>>();
    let exe = std::fs::read(env!("CARGO_BIN_EXE_IsItGreenYet-cli")).expect("exe");
    let version = iigy_version::INFORMATIONAL_VERSION;
    let number = version.split('+').next().expect("a version number");
    for (name, value) in [
        ("FileVersion", format!("{number}.0").as_str()),
        ("ProductVersion", version),
        ("ProductName", "IsItGreenYet"),
        ("FileDescription", "IsItGreenYet-cli"),
        ("LegalCopyright", "Copyright (c) 2026 Marvin (marvin3991)"),
    ] {
        let (field, value) = (utf16(&format!("{name}\0")), utf16(&format!("{value}\0")));
        // 欄位名稱後面補齊到 4 個位元組，接著就是內容。
        let found = (0..exe.len().saturating_sub(field.len() + value.len() + 4)).any(|at| {
            exe[at..].starts_with(&field)
                && [0, 2].iter().any(|padding| exe[at + field.len() + padding..].starts_with(&value))
        });
        assert!(found, "{name}");
    }
}

/// 退出碼 0，stderr 沒有內容。
fn assert_quiet_success(output: &Output) {
    assert_eq!(output.status.code(), Some(0), "{}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(String::from_utf8_lossy(&output.stderr), "");
}

#[test]
fn help與notices印到stdout() {
    let help = cli("--help").output().expect("exe");
    assert_quiet_success(&help);
    assert!(help.stdout.starts_with(b"Usage:\r\n  IsItGreenYet-cli status --json [--refresh]\r\n"));
    assert!(help.stdout.is_ascii());

    let notices = cli("notices").output().expect("exe");
    assert_quiet_success(&notices);
    assert_eq!(notices.stdout, embedded_notices::read_all().as_bytes());
}

/// docs/cli.zh-TW.md：管線另一端先關閉、stdout 不能寫入時不回報錯誤，退出碼仍是 0。
#[test]
fn 管線另一端先關閉或stdout不能寫入時退出碼仍是0() {
    for argument in ["--help", "notices"] {
        // 啟動之前就關掉。
        let (reader, writer) = io::pipe().expect("pipe");
        drop(reader);
        assert_quiet_success(&cli(argument).stdout(writer).output().expect("exe"));

        // 只能讀的檔案。
        let read_only = File::open(env!("CARGO_BIN_EXE_IsItGreenYet-cli")).expect("file");
        assert_quiet_success(&cli(argument).stdout(read_only).output().expect("exe"));
    }

    // 寫到一半關掉：全文比管線的緩衝區大，讀一點就不讀了。
    let (mut reader, writer) = io::pipe().expect("pipe");
    let child = cli("notices").stdout(writer).spawn().expect("exe");
    reader.read_exact(&mut [0; 1]).expect("the first byte");
    drop(reader);
    assert_quiet_success(&child.wait_with_output().expect("exe"));
}
