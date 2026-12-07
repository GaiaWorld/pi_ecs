"""构建手册、检查目录与链接，并运行所有 Rust 示例。"""

import json
import os
import re
import subprocess
import tempfile
from pathlib import Path
from urllib.parse import unquote, urlsplit

BOOK = Path(__file__).resolve().parent
ROOT = BOOK.parent
SRC = BOOK / "src"
LINK = re.compile(r"\]\(([^\s)]+)\)")
RUST = re.compile(r"^([~\x60]{3})rust[ \t]*\n(.*?)^\1[ \t]*$", re.M | re.S)
EXPECTED_STDOUT = {
    "ecs-guide-1": "总分：1\n总分：3\n",
    "first-system-1": "系统已启动\n位置：[5]\n",
}


def check_links():
    pages = set(SRC.glob("*.md")) - {SRC / "SUMMARY.md", SRC / "404.md"}
    contents = (SRC / "SUMMARY.md").read_text(encoding="utf-8")
    listed = [SRC / url for url in LINK.findall(contents)]
    assert set(listed) == pages and len(listed) == len(pages), "目录有遗漏、重复或未知章节"
    for page in [*pages, SRC / "404.md", *BOOK.glob("*.md")]:
        for match in LINK.finditer(page.read_text(encoding="utf-8")):
            link = urlsplit(match[1])
            if not link.scheme and not link.netloc:
                target = page.parent / unquote(link.path) if link.path else page
                assert target.is_file(), f"{page.name}: 无效链接 {match[1]}"
                if link.fragment:
                    html = BOOK / "html" / target.with_suffix(".html").name
                    assert f'id="{unquote(link.fragment)}"' in html.read_text(encoding="utf-8"), (
                        f"{page.name}: 无效锚点 {match[1]}"
                    )
    print(f"通过目录和本地链接检查：{len(pages)} 页", flush=True)


def check_rust():
    sources = []
    for page in sorted(SRC.glob("*.md")):
        for index, (_, code) in enumerate(RUST.findall(page.read_text(encoding="utf-8")), 1):
            sources.append((f"{page.stem}-{index}", code))
    assert sources, "未找到 Rust 代码块"
    with tempfile.TemporaryDirectory(prefix="pi-ecs-book-") as tmp:
        project = Path(tmp)
        # 用仓库锁文件选择同一套依赖版本；临时项目会添加自己的包记录。
        (project / "Cargo.lock").write_bytes((ROOT / "Cargo.lock").read_bytes())
        manifest = (
            '[package]\nname = "pi_ecs_book_checks"\nversion = "0.0.0"\nedition = "2021"\n'
            '[dependencies]\npi_ecs = { path = ' + json.dumps(str(ROOT), ensure_ascii=False) + ' }\n'
            'pi_ecs_command = { path = '
            + json.dumps(str(ROOT / "crates" / "pi_ecs_command"), ensure_ascii=False) + ' }\n'
        )
        (project / "Cargo.toml").write_text(manifest, encoding="utf-8")
        bins = project / "src" / "bin"
        bins.mkdir(parents=True)
        target = ROOT / "target" / "book-checks"
        env = {**os.environ, "CARGO_TARGET_DIR": str(target)}
        for name, code in sources:
            assert re.search(r"^fn main\(", code, re.M), f"{name}: 缺少 main，不能直接复制运行"
            (bins / f"{name}.rs").write_text(code, encoding="utf-8")
        subprocess.run(["cargo", "build", "--bins", "--quiet"], cwd=project, env=env, check=True)
        for name, _ in sources:
            binary = target / "debug" / name
            print(f"运行 {name}", flush=True)
            if os.name == "nt":
                binary = binary.with_suffix(".exe")
            result = subprocess.run([binary], check=True, stdout=subprocess.PIPE, encoding="utf-8")
            if name in EXPECTED_STDOUT:
                assert result.stdout == EXPECTED_STDOUT[name], f"{name}: 输出与教程不符"
            print(result.stdout, end="", flush=True)
    print(f"通过 Rust 程序检查：{len(sources)} 个")


if __name__ == "__main__":
    subprocess.run(["mdbook", "build", str(BOOK)], check=True)
    check_links()
    check_rust()
