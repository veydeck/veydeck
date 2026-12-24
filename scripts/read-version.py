"""从标准输入读取工作空间清单，输出可用于发布标签和制品名的版本号。"""

import re
import sys
import tomllib

# SemVer 的核心版本和纯数字预发布标识不允许前导零。
NUMBER = r"(?:0|[1-9][0-9]*)"
IDENTIFIER = rf"(?:{NUMBER}|[0-9]*[A-Za-z-][0-9A-Za-z-]*)"
VERSION = re.compile(
    rf"{NUMBER}\.{NUMBER}\.{NUMBER}"
    rf"(?:-{IDENTIFIER}(?:\.{IDENTIFIER})*)?"
    r"(?:\+[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?"
)


def main() -> None:
    """解析当前提交或已有标签中的 Cargo.toml，拒绝缺失或非法的版本号。"""
    try:
        version = tomllib.load(sys.stdin.buffer)["workspace"]["package"]["version"]
    except (KeyError, TypeError, tomllib.TOMLDecodeError) as error:
        sys.exit(f"Cannot read Cargo.toml workspace.package.version: {error}")
    if not isinstance(version, str) or not VERSION.fullmatch(version):
        sys.exit(f"Invalid Cargo.toml workspace.package.version: {version!r}")
    print(version)


if __name__ == "__main__":
    main()
