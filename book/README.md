# pi_ecs 中文手册

可直接阅读[目录](src/SUMMARY.md)，从[快速开始](src/getting-started.md)上手；有 Bevy 使用经验则可从[专题对照](src/bevy.md)进入。

## 在本地阅读

在仓库根目录运行，使用 mdBook 0.5：

~~~sh
cargo install mdbook --version 0.5.4 --locked
mdbook serve book --open
~~~

只生成静态页时运行 `mdbook build book`，入口是 `book/html/index.html`。需要查完整 Rust API 签名时，从仓库根目录运行 `cargo doc --workspace --no-deps --locked --open`。

## 复验

发布到站点子目录时，在 `book.toml` 的 `[output.html]` 中设置实际前缀，例如 `site-url = "/pi_ecs/"`，这样自定义 404 页上的链接也会回到手册。

~~~sh
python -X utf8 book/check.py
~~~

脚本构建 HTML、校验目录与本地链接，并从 Markdown 提取 Rust 程序，用 Cargo 编译后逐一运行。

维护材料：[计划](计划.md) · [结构分析](结构分析.md) · [初轮参考调研](参考结构与覆盖.md) · [审查与验证记录](审查记录.md)。
