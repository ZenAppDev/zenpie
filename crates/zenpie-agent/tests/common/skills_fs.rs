use std::fs;
use std::path::Path;

pub fn write_file(path: &Path, bytes: &[u8]) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent dirs");
    }
    fs::write(path, bytes).expect("write test file");
}

pub fn create_dir_link(link: &Path, target: &Path) {
    if let Some(parent) = link.parent() {
        fs::create_dir_all(parent).expect("create link parent");
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link).expect("create unix symlink");
    }
    #[cfg(windows)]
    {
        if std::os::windows::fs::symlink_dir(target, link).is_ok() {
            return;
        }
        let link_win = link.to_string_lossy().replace('/', "\\");
        let target_win = target.to_string_lossy().replace('/', "\\");
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J", &link_win, &target_win])
            .status()
            .expect("invoke mklink /J");
        assert!(status.success(), "mklink /J failed for {}", link.display());
    }
}

pub fn install_skills_plugin(data: &Path, id: &str) {
    let manifest = format!(
        r#"schema_version = 1
id = {id:?}
name = "Test Skills Hub"
version = "1.0.0"
abi_version = "1.0"
kind = "declarative"
activation = "lazy"
repository = "https://github.com/example/{id}"
description = "test skills plugin"

[[modules]]
slot = "skills"
name = "default"
cardinality = "exclusive"
"#
    );
    write_file(
        &data.join("plugins").join(id).join("plugin.toml"),
        manifest.as_bytes(),
    );
}
