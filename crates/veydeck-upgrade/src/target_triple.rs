//! Veydeck 升级包平台标识。

use thiserror::Error;

/// targetTriple 解析错误。
#[derive(Debug, Error)]
pub enum TargetTripleError {
    #[error("unsupported or mismatched Linux targetTriple")]
    Invalid,
}

/// 返回当前运行平台的 Veydeck targetTriple。
pub fn current_target_triple() -> &'static str {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => "linux-x86_64",
        ("linux", "aarch64") => "linux-aarch64",
        _ => panic!("unsupported Veydeck platform"),
    }
}

/// 规范化并校验 targetTriple。
pub fn normalize_target_triple(value: &str) -> Result<String, TargetTripleError> {
    match value {
        "linux-x86_64" | "linux-aarch64" => Ok(value.to_owned()),
        _ => Err(TargetTripleError::Invalid),
    }
}

/// 核验小端 ELF64 的机器类型，防止将其他平台的组件写入运行目录。
pub fn validate_binary_platform(bytes: &[u8], platform: &str) -> Result<(), TargetTripleError> {
    let machine = match platform {
        "linux-x86_64" => 62,
        "linux-aarch64" => 183,
        _ => return Err(TargetTripleError::Invalid),
    };
    if !bytes.starts_with(b"\x7fELF\x02\x01") || bytes.get(18..20) != Some(&[machine, 0]) {
        return Err(TargetTripleError::Invalid);
    }
    Ok(())
}
