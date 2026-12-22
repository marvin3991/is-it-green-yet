//! 只在 Windows 上比對：檔案共用規則、唯讀檔與資料夾的結果是 Windows 的行為。
#![cfg(windows)]

use std::fs::{self, OpenOptions};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use iigy_core::data::database_initializer::{count_backups, discard, move_with_sidecars, set_aside};
use iigy_core::time::DateTimeOffset;
use iigy_test_support::{ManualClock, TempWorkspace};
use serde_json::{Value, json};

use super::data_show::{Load, show_result};
use super::{assert_same, lines};

const NAME: &str = "data_backups";

#[test]
fn 編號備份的檔名判斷和dotnet版相同() {
    let workspace = TempWorkspace::new();
    let mut differences = Vec::new();
    for line in lines(NAME) {
        let (Some(database), Some(name)) = (line["database"].as_str(), line["name"].as_str()) else {
            continue;
        };
        fs::write(workspace.file(name), "x").unwrap();

        let actual = count_backups(&workspace.file(database)).unwrap();

        fs::remove_file(workspace.file(name)).unwrap();

        if json!(actual) != line["count"] {
            differences.push(format!("{database} {name}: C# {}, Rust {actual}", line["count"]));
        }
    }
    assert_same(NAME, &differences);
}

#[test]
fn 改名與丟棄之後剩下的檔案和dotnet版相同() {
    let mut differences = Vec::new();
    for line in lines(NAME) {
        let Some(operation) = line["operation"].as_str() else {
            continue;
        };
        let folder = Folder(TempWorkspace::new());
        for item in line["items"].as_array().unwrap() {
            folder.create(item[0].as_str().unwrap(), item[1].as_str().unwrap());
        }

        let result = {
            let _holder = line["held"].as_array().map(|held| {
                let share = held[1].as_u64().unwrap() as u32;
                OpenOptions::new().read(true).share_mode(share).open(folder.path(held[0].as_str().unwrap())).unwrap()
            });
            run(&folder.path("cache.db"), operation, Load::load(&line["now"]))
        };

        let left = folder.left();
        if result != line["result"] || left != line["left"] {
            let input = json!([operation, line["items"], line["held"]]);
            differences.push(format!("{input}\n   C#   {} {}\n   Rust {result} {left}", line["result"], line["left"]));
        }
    }
    assert_same(NAME, &differences);
}

fn run(database: &Path, operation: &str, now: DateTimeOffset) -> Value {
    let clock = ManualClock::with_offset(now, now.offset());
    match operation {
        "set_aside" => show_result(
            &set_aside(database, &*clock)
                .map(|backup| backup.map(|path| path.file_name().unwrap().to_str().unwrap().to_owned())),
        ),
        "discard" => show_result(&discard(database)),
        "move" | "overwrite" => {
            let at = now.civil();
            let stamp =
                format!("{}{:02}{:02}{:02}{:02}{:02}", at.year, at.month, at.day, at.hour, at.minute, at.second);
            let backup = database.with_file_name(format!("cache.db.corrupt-{stamp}.bak"));
            show_result(&move_with_sidecars(database, &backup, operation == "overwrite"))
        }
        other => panic!("{other}"),
    }
}

/// 唯讀的檔刪不掉，收尾之前要先還原。
struct Folder(TempWorkspace);

impl Folder {
    fn path(&self, name: &str) -> PathBuf {
        self.0.file(name)
    }

    fn create(&self, name: &str, kind: &str) {
        let path = self.path(name);
        if kind == "directory" {
            return fs::create_dir(path).unwrap();
        }
        fs::write(&path, name).unwrap();
        if kind == "readonly" {
            set_read_only(&path, true);
        }
    }

    /// 剩下的檔案與它們的內容（原本的檔名）；資料夾的內容是 null。TempWorkspace 自己建的 logs 不算。
    fn left(&self) -> Value {
        let mut entries: Vec<(String, Value)> = fs::read_dir(self.0.root())
            .unwrap()
            .map(|entry| entry.unwrap())
            .filter(|entry| entry.file_name() != "logs")
            .map(|entry| {
                let content =
                    if entry.path().is_file() { json!(fs::read_to_string(entry.path()).unwrap()) } else { Value::Null };
                (entry.file_name().into_string().unwrap(), content)
            })
            .collect();
        entries.sort_by(|a, b| a.0.encode_utf16().cmp(b.0.encode_utf16()));
        json!(entries)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        for entry in fs::read_dir(self.0.root()).unwrap() {
            set_read_only(&entry.unwrap().path(), false);
        }
    }
}

fn set_read_only(path: &Path, read_only: bool) {
    let mut permissions = fs::metadata(path).unwrap().permissions();
    permissions.set_readonly(read_only);
    fs::set_permissions(path, permissions).unwrap();
}
