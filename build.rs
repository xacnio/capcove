//! Embeds the Google OAuth client from the environment or `.env`, XOR-masked
//! the same way the recorder build does.

use std::env;
use std::path::Path;

fn main() {
    #[cfg(windows)]
    embed_icon();
    let env_file = Path::new(&env::var("CARGO_MANIFEST_DIR").unwrap_or_default()).join(".env");
    println!("cargo:rerun-if-changed={}", env_file.display());
    println!("cargo:rerun-if-env-changed=GOOGLE_CLIENT_ID");
    println!("cargo:rerun-if-env-changed=GOOGLE_CLIENT_SECRET");

    let from_file: Vec<(String, String)> = std::fs::read_to_string(&env_file)
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .filter_map(|line| line.split_once('='))
        .map(|(key, value)| (key.trim().to_owned(), value.trim().trim_matches(['"', '\'']).to_owned()))
        .collect();
    let lookup = |key: &str| {
        env::var(key).ok().or_else(|| from_file.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone())).unwrap_or_default()
    };

    let seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().subsec_nanos();
    let mut state = seed as u64 ^ 0x517c_c1b7_2722_0a95;
    let key: Vec<u8> = (0..32)
        .map(|_| {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((state >> 33) ^ state) as u8
        })
        .collect();
    let mask = |data: String| -> Vec<u8> { data.bytes().zip(key.iter().cycle()).map(|(b, k)| b ^ k).collect() };

    let content = format!(
        "pub const KEY: &[u8] = &{key:?};\npub const CLIENT_ID: &[u8] = &{:?};\npub const CLIENT_SECRET: &[u8] = &{:?};\n",
        mask(lookup("GOOGLE_CLIENT_ID")),
        mask(lookup("GOOGLE_CLIENT_SECRET")),
    );
    std::fs::write(Path::new(&env::var("OUT_DIR").unwrap()).join("credentials.rs"), content).unwrap();
}

/// Gives the exe its icon (also used by the window) and version info.
#[cfg(windows)]
fn embed_icon() {
    let root = Path::new(&env::var("CARGO_MANIFEST_DIR").unwrap()).to_path_buf();
    let icon = root.join("assets").join("app").join("icon.ico");
    println!("cargo:rerun-if-changed={}", icon.display());
    let version = env::var("CARGO_PKG_VERSION").unwrap_or_default();
    let numbers: Vec<u16> = version.split('.').map(|part| part.parse().unwrap_or(0)).chain([0; 4]).take(4).collect();
    let [a, b, c, d] = [numbers[0], numbers[1], numbers[2], numbers[3]];
    let rc = format!(
        r#"1 ICON "{icon}"
1 VERSIONINFO
FILEVERSION {a},{b},{c},{d}
PRODUCTVERSION {a},{b},{c},{d}
FILEOS 0x40004
FILETYPE 0x1
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904B0"
    BEGIN
      VALUE "CompanyName", "xacnio"
      VALUE "FileDescription", "Capcove"
      VALUE "FileVersion", "{version}"
      VALUE "InternalName", "capcove"
      VALUE "OriginalFilename", "capcove.exe"
      VALUE "ProductName", "Capcove"
      VALUE "ProductVersion", "{version}"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
"#,
        icon = icon.display().to_string().replace('\\', "/"),
    );
    let rc_path = Path::new(&env::var("OUT_DIR").unwrap()).join("capcove.rc");
    std::fs::write(&rc_path, rc).unwrap();
    embed_resource::compile(&rc_path, embed_resource::NONE).manifest_optional().unwrap();
}
