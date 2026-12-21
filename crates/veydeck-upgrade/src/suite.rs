//! 套件原地升级的版本边界。全新安装和平台自身的升级不使用此规则。

use semver::Version;

/// 只有 Beta、RC 和正式版参与平滑升级，未知预发布阶段也仅允许全新安装。
pub fn supports_suite_upgrade(version: &Version) -> bool {
    let stage = version.pre.as_str().split('.').next().unwrap_or_default();
    version.pre.is_empty() || stage.eq_ignore_ascii_case("beta") || stage.eq_ignore_ascii_case("rc")
}

/// 可跳过中间版本，构建元数据不改变优先级。通道可见性由主控另行判断。
pub fn can_upgrade_suite(current: &Version, target: &Version) -> bool {
    supports_suite_upgrade(current)
        && supports_suite_upgrade(target)
        && target.cmp_precedence(current).is_gt()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 即使打开测试通道，也不能把 Alpha 当作起点或目标。
    #[test]
    fn fresh_install_only_stages_are_excluded() {
        let parse = |v: &str| Version::parse(v).unwrap();
        for stage in ["alpha", "alpha.1", "Alpha.2", "preview.1"] {
            let current = parse(&format!("1.0.0-{stage}"));
            for target in ["1.0.0-alpha.3", "1.0.0-beta.1", "1.0.0-rc.1", "2.0.0"] {
                assert!(!can_upgrade_suite(&current, &parse(target)));
            }
            assert!(!can_upgrade_suite(&parse("0.9.0"), &current));
        }
    }

    /// 从首个 Beta 即可直达后续支持的版本。
    #[test]
    fn skips_intermediate_versions_without_downgrading() {
        let parse = |v: &str| Version::parse(v).unwrap();
        for (old, next) in [
            ("1.0.0-beta.1", "1.0.0-beta.10"),
            ("1.0.0-beta.2", "2.0.0-rc.1"),
            ("1.0.0-rc.2", "1.0.0"),
            ("1.0.0", "3.0.0-beta.1"),
            ("1.0.0+alpha.1", "3.0.0"),
        ] {
            assert!(can_upgrade_suite(&parse(old), &parse(next)));
            assert!(!can_upgrade_suite(&parse(next), &parse(old)));
        }
        assert!(!can_upgrade_suite(&parse("1.0.0"), &parse("1.0.0+build")));
    }
}
