<a href="https://paste.fastthree.com/?lang=zh">
  <picture>
    <source media="(prefers-reduced-motion: reduce) and (prefers-color-scheme: dark)" srcset="./docs/assets/readme/zh/clipboard-still-dark.webp">
    <source media="(prefers-reduced-motion: reduce)" srcset="./docs/assets/readme/zh/clipboard-still-light.webp">
    <source media="(prefers-color-scheme: dark)" srcset="./docs/assets/readme/zh/clipboard-dark.webp">
    <img src="./docs/assets/readme/zh/clipboard-light.webp" width="100%" alt="快贴 KwikPaste 官网演示。悬停查看完整邀请，单独复制会议号 881 234 5678。">
  </picture>
</a>

<p align="center">
  <strong>快贴 KwikPaste</strong> · 免费开源的剪贴板管理器
</p>
<p align="center">
  <a href="https://github.com/ManSanDADADA/KwikPaste/releases/latest"><strong>下载快贴</strong></a> · <a href="https://paste.fastthree.com/?lang=zh">官网演示</a> · <a href="./docs/CHANGELOG.zh-CN.md">更新日志</a> · <a href="./docs/README.en-US.md">English</a>
</p>

按 <kbd>Alt+C</kbd>（Mac 上按 <kbd>⌃⌥C</kbd>）找回复制过的文字、图片和文件。支持搜索正文和备注，也能按来源应用和内容类型筛选。

## 纯 Rust 架构，GPU 原生渲染

快贴 2.x 的桌面端用纯 Rust 编写。剪贴板监听、SQLite FTS5 全文搜索和界面交互都在主进程完成。[GPUI](https://www.gpui.rs) 直接调用 GPU 绘制窗口，Windows 使用 Direct3D 11，macOS 使用 Metal，无需内嵌 WebView。

这次 Windows 自测中，收起面板一分钟后，**主进程独占的物理内存从 20.8 MiB 降至 2.5 MiB，减少约 88%。**

<picture>
  <source media="(max-width: 660px) and (prefers-color-scheme: dark)" srcset="./docs/assets/readme/zh/memory-narrow-dark.webp">
  <source media="(max-width: 660px)" srcset="./docs/assets/readme/zh/memory-narrow-light.webp">
  <source media="(prefers-color-scheme: dark)" srcset="./docs/assets/readme/zh/memory-dark.webp">
  <img src="./docs/assets/readme/zh/memory-light.webp" width="100%" alt="Windows x64 自测。快贴主进程的专用工作集在收起面板约 30 秒时下降，60 秒时为 2.5 MiB，再次唤起到首帧为 8.0 毫秒。">
</picture>

<sub>快贴 2.1.1 · Windows x64 · 1,000 条模拟记录 · 三轮中位数</sub>

- **按需加载**　列表按页读取，只预取附近的记录。即使是 4K 大图，也只按显示尺寸缓存缩略图。
- **收起即清理**　取消未完成的解码，从 GPU 图集中移除缩略图。列表缓存最多留下首页的 30 条记录。
- **闲置再收缩**　所有窗口连续隐藏 30 秒后，快贴请求 Windows 收缩工作集。中途打开面板会重新计时。

<details>
<summary>查看测试方法、逐秒数据与内存管理源码</summary>

测试使用快贴 2.1.1 的 Windows x64 便携版发布构建。自测模式使用真实列表和数据库，关闭系统剪贴板监听。1,000 条模拟记录中有 111 张图片，其中 6 张为 4K。每轮重新启动进程，面板打开 2 秒后采样，收起后每秒记录一次，60 秒后再次打开。各指标和曲线的每个时间点均取三轮中位数。

| 主进程指标 | 打开时 | 收起 60 秒后 |
| --- | ---: | ---: |
| 专用工作集 | 20.8 MiB | 2.5 MiB |
| 总工作集 | 68.0 MiB | 6.3 MiB |
| 专用提交量 | 176.9 MiB | 90.6 MiB |

图中显示主进程的专用工作集。总工作集还包括共享页，专用提交量则包含当前未驻留的已提交内存。

**再次唤起到首帧为 8.0 ms**，从运行中的主进程收到显示指令开始计时，不含冷启动。设备、扩展和使用方式都会影响结果。

[逐秒采样 CSV](./docs/assets/readme/windows-x64-2.1.1.csv) · [分页缓存](./crates/kwikpaste-app/src/clipboard/model/list_model.rs) · [缩略图缓存](./crates/kwikpaste-app/src/clipboard/view/image_cache.rs) · [工作集收缩](./crates/kwikpaste-app/src/platform/trim.rs) · [首帧计时](./crates/kwikpaste-app/src/platform/panel.rs)

</details>

## 群里发了一整段，你只要会议号

复制整条邀请，鼠标悬停就能看全文。快贴会标出时间、会议号、邮箱和链接，点其中一项就能单独复制或粘贴。想取一句话里的几个字，切到「选词」拖选就行。

<picture>
  <source media="(max-width: 660px) and (prefers-color-scheme: dark)" srcset="./docs/assets/readme/zh/selection-narrow-dark.webp">
  <source media="(max-width: 660px)" srcset="./docs/assets/readme/zh/selection-narrow-light.webp">
  <source media="(prefers-color-scheme: dark)" srcset="./docs/assets/readme/zh/selection-dark.webp">
  <img src="./docs/assets/readme/zh/selection-light.webp" width="100%" alt="原文模式标出时间、会议号、邮箱和链接，选词模式可以单独点选字词。">
</picture>

## 左栏翻历史，右栏放收藏

左栏显示最近复制的内容。把评审邀请和海报放进右栏的同一分组，新记录再多也不会把它们挤走。要把资料链接和会议通知一起发出去，勾选两条，一次粘贴。

<picture>
  <source media="(max-width: 660px) and (prefers-color-scheme: dark)" srcset="./docs/assets/readme/zh/library-narrow-dark.webp">
  <source media="(max-width: 660px)" srcset="./docs/assets/readme/zh/library-narrow-light.webp">
  <source media="(prefers-color-scheme: dark)" srcset="./docs/assets/readme/zh/library-dark.webp">
  <img src="./docs/assets/readme/zh/library-light.webp" width="100%" alt="双栏并排显示历史与收藏。多选模式下，资料链接和评审邀请已勾选，随时可以合并粘贴。">
</picture>

<sub>截图取自 Windows 客户端，内容为示例数据。动图来自官网演示。</sub>

<details>
<summary>更多用法 · 纯文本粘贴、拖放与自动分组</summary>

- **去掉格式**　快贴保留 HTML 和 RTF 富文本。给「粘贴为纯文本」设一个全局快捷键，贴入文档时就能沿用目标样式。
- **直接拖放**　把图片或文件从历史拖进聊天窗口，也可以从记录定位到原文件。
- **自动整理**　按来源应用把新记录自动放进分组。重要的内容可以置顶、加备注，之后搜备注也能找到。

</details>

## 翻译整张海报，保留原来的排版

打开「图片文字识别」，就能在本机搜索图片里的字。装上「截图」和「翻译」扩展，框选海报后可以只复制译文，也可以保存按原位置排版的译图。

<a href="https://paste.fastthree.com/?lang=zh#capture">
  <picture>
    <source media="(prefers-reduced-motion: reduce) and (prefers-color-scheme: dark)" srcset="./docs/assets/readme/zh/translate-still-dark.webp">
    <source media="(prefers-reduced-motion: reduce)" srcset="./docs/assets/readme/zh/translate-still-light.webp">
    <source media="(prefers-color-scheme: dark)" srcset="./docs/assets/readme/zh/translate-dark.webp">
    <img src="./docs/assets/readme/zh/translate-light.webp" width="100%" alt="官网截图翻译演示。北馆设计周海报从英文变成中文，日期和入场信息保留在原来的位置。">
  </picture>
</a>

**截图翻译**支持 macOS 和 Windows x64。Windows 需要 PP-OCRv6 模型，macOS 默认使用系统自带的文字识别。原图留在本机，只有待译文字会发给你选定的翻译服务。Windows 和 macOS 都支持识别已复制的图片。

## 本机保存，按需同步

- **收录与隐私**　历史、搜索索引、缓存和设置都保存在本机。你可以排除指定应用、设置保留期限。识别出的私钥和令牌默认保存并遮盖显示，也可设置为不收录。
- **跨设备使用**　同一局域网内用配对码直连，跨网络可开启远程同步。两种方式都能只同步收藏或已分组的记录。离线模式下局域网同步仍可用。
- **备份与导出**　可以只备份某个分组，也能导出加密的 `.kwikpastebak` 备份。整理资料时还可以导出 Excel 或 Markdown。

<details>
<summary>查看更多客户端截图 · 外观与布局、局域网同步</summary>

**外观与布局**　实时预览主题、窗口材质和文字大小。

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="./docs/assets/readme/zh/appearance-dark.webp">
  <img src="./docs/assets/readme/zh/appearance-light.webp" width="100%" alt="Windows 偏好设置中的外观与布局，包含窗口预览、主题、材质和文字大小。">
</picture>

**局域网同步**　选择发送的内容，以及收到后是否写入剪贴板。

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="./docs/assets/readme/zh/sync-dark.webp">
  <img src="./docs/assets/readme/zh/sync-light.webp" width="100%" alt="局域网同步设置，可以只发送收藏或已分组的记录，单独选择是否写入接收设备的剪贴板。">
</picture>

</details>

## 安装与快捷键

从[官网](https://paste.fastthree.com/?lang=zh#download-section)或 [GitHub Releases](https://github.com/ManSanDADADA/KwikPaste/releases/latest) 下载。

- **Windows**　按架构选择 x64 或 ARM64。安装版用 `-setup.exe`，便携版用 `_portable.zip`。
- **macOS**　下载 `.dmg`，Apple 芯片选 `aarch64`，Intel 选 `x64`。也可以用 [Homebrew](https://github.com/ManSanDADADA/homebrew-tap) 安装。

```bash
brew install --cask \
  mansandadada/tap/kwikpaste
```

| 操作 | Windows | macOS |
| --- | --- | --- |
| 打开历史 | `Alt+C` | `⌃⌥C` |
| 偏好设置 | `Alt+X` | `⌥X` |
| 截图扩展 | `Alt+A` | `⌃⌥A` |

以上是新安装时的默认快捷键，升级会保留原有设置。Mac 上的 `⌃` 和 `⌥` 分别是 Control 和 Option。Windows 还可以用 `Win+V` 打开快贴。

<details>
<summary>首次启动、Windows 便携版与从 1.x 升级</summary>

- **首次启动**　安装包暂未进行平台代码签名，可能出现系统提示。请先核实下载来源。Windows 可在「更多信息」查看详情，macOS 可在「系统设置 → 隐私与安全性」查看。应用内更新会在安装前校验更新包签名。
- **便携版**　解压后运行 `KwikPaste\KwikPaste.exe`，保留旁边的 `portable.txt`。历史、设置和日志存放在同目录的 `data` 文件夹。迁移时复制整个文件夹，安装版与便携版不能同时运行。
- **从 1.x 升级**　请先在旧版中「导出备份」，再手动下载 2.x 覆盖安装。历史、分组、设置和图片都会保留。1.x 不会自动升级到 2.x，也无法再读取升级后的数据。回退需要旧版备份。

</details>

<details>
<summary>macOS 权限排查</summary>

在 macOS 27.3 及以上版本，先用「文本编辑」复制一行文字，打开快贴历史，再检查「系统设置 → 隐私与安全性」。

- **没有新记录**　查看「从其他 App 粘贴」是否允许快贴读取剪贴板。
- **有记录但回车无法粘贴**　在「系统与 App 保护覆盖」中添加 KwikPaste，选择允许粘贴的目标 App。也可以右键复制记录，再到目标 App 按 `⌘V`。

普通复制粘贴无需完全磁盘访问权限，详见 [Apple 的按应用授权说明](https://support.apple.com/149699)。截图扩展需要 macOS 12.3 及以上版本和屏幕录制权限。

</details>

## 参与开发

[贡献指南](./docs/CONTRIBUTING.zh-CN.md) · [反馈问题](https://github.com/ManSanDADADA/KwikPaste/issues) · [Apache-2.0 许可证](./LICENSE)

快贴 1.x 基于 Apache-2.0 许可的 [EcoPaste](https://github.com/EcoPasteHub/EcoPaste) 二次开发，2.0 起用 Rust 原生重写。
