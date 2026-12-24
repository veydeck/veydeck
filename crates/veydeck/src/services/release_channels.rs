//! 软件和套件共用的在线版本选择规则，调用前先排除不符合用途的版本。

use semver::Version;

/// 每个产品独立按 SemVer 降序扫描，正式版之后的预发布版也不再提供。
#[derive(Default)]
pub(crate) struct LatestChannels {
    stable: bool,
    prerelease: bool,
}

impl LatestChannels {
    /// 调用方保证按优先级降序输入，构建元数据不占用额外名额。
    pub(crate) fn take(&mut self, version: &Version) -> bool {
        if self.stable {
            return false;
        }
        if version.pre.is_empty() {
            self.stable = true;
            return true;
        }
        !std::mem::replace(&mut self.prerelease, true)
    }
}
