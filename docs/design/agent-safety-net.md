# Agent 安全网（用 Git 记录改动）

状态：2026-12-06 用户定方案，施工中。下个版本 TOP5 之一（问题收集表里相关请求十几票：Agent 改笔记的快照、回滚、和人同时编辑的冲突；版本历史、差异、回滚等）。

## 方案

用 Git 做文件夹的版本历史。

- **文件夹已经是 Git 仓库**（文件夹本身或它的上层有 `.git`）：直接用它。用户自己的提交照常当历史读出来。
- **还不是**：Agent 第一次要改这个文件夹时，应用弹一个小提示：
  - 标题「用 Git 记录这个文件夹的改动？」，说明「Agent 的每次改动都能查看和撤回。」
  - 按钮〔初始化〕〔不用〕〔总是初始化〕。「总是初始化」= 打开全局设置，以后被 Agent 编辑的文件夹都自动初始化，不再问；设置页有这个开关。点「不用」的文件夹记住，不再问。
  - CLI 和 MCP 没有界面：按全局设置走；没设置就照常写入，在输出里提示怎么开（`quiet git on`）。
- **提交**：Agent 的每一轮改动（一条 CLI 命令、一次 `quiet run` 脚本、一次 MCP 调用）是一次提交，作者写 Agent 名（Claude Code、Codex……），认不出就写「命令行」；用户自己的编辑在停笔一会儿后合成一次提交，作者写「你」。Agent 动手前，先把文件夹里还没记录的改动以「你」提交，免得别人的改动算到 Agent 头上。
- **撤回**：整批退回就是 revert，界面里叫「撤回这次改动」。在那之后没再改过的文件直接还原；又改过的文件不偷偷合并，保持现状、用冲突条让用户选（CLI：列出来，`--take PATH` 指定的照样还原），其余文件照常撤回。撤回本身也是一次提交，可以再撤回。

## 约束

- 纯 Rust 的 gix（`default-features = false`，只开 `sha1`、`revision`），不依赖系统里装的 git，不开网络；iOS、Android 都能编译（wasm 不编）。
- **不碰用户的仓库状态**：自动提交只写 `refs/quiet/history/<库 id>`，直接从工作区文件建树，不动用户的分支、HEAD、暂存区和工作区。文件夹在一个更大仓库的子目录里时，我们的树只含这个文件夹，读用户历史时只看动到这个子目录的提交。
- **云盘里的文件夹不放 `.git`**：iCloud、Dropbox、OneDrive、Google Drive 等路径下的文件夹，或开了 Quiet 云同步的文件夹，仓库放在应用数据目录（`<本机数据>/quiet-md/git/<库 id>.git`，外置的 git dir），历史只在本机。扫描（`shown::SKIP`）和云同步（`remote::engine::synced`）都跳过 `.git`，有测试。
- **不进 Git 的**：`.git`、`.quiet/`、扫描本来就不进的目录（`node_modules` 等）、`.gitignore` 排除的、超过 20 MB 的文件（大图、PDF、视频）。
- 不改文档库格式：仓库是文件夹旁的东西，旧版本不读。
- **性能**：提交以上次的树为底，只重新哈希这次写到的文件（CLI 知道写了哪些，应用的 watcher 知道哪些变了）。2 万文件的库实测：已知路径的提交 13 ms；全量看一遍 106 ms（按大小和修改时间复用 blob，只读变了的）；第一次建立 6 s（只一次，应用里放后台）。停笔提交用一次性定时器，不轮询，空闲 CPU 为 0。
- **用户自己的仓库**：建树遵守它的 `.gitignore`（含文件夹上层的）和 `info/exclude`。更新引用走 gix 的锁文件、按读到的旧值比对；用户同时在跑 git、拿不到锁时这次不提交，改动进下一次提交，不会弄坏仓库。
- **没人回答过、或选了「不用」的文件夹**：不建任何东西，不写 `.git`（外置的也不写），有测试。
- 用户在 CLI 里说过的「初始化 / 不用」和「总是初始化」存在本机设置目录的 `git-history.json`（`git_history::Choices`），应用、CLI、MCP 共用。

## 顺带修

「你正在编辑的那篇被外部改了，一保存就覆盖」：现在 Markdown 会用编辑器的版本覆盖外部改动（外部版本只剩一份快照），DocxXML 会拒绝保存弹窗。改成：能自动合并就合并（`merge3`，按块），同一段两边都改了出冲突条（沿用云同步的冲突条：保留我的 / 用对方的 / 都留），撤销栈保留。

## 不做（这版）

- 三级保护（Agent 只读 / Agent 看不到 / 只读）。
- 建议模式（Agent 以批注提修改、人接受后再写入）：等评论功能照飞书完善后再接，接受的那一刻照常提交、可撤回。

## 实现

| 部分 | 位置 | 状态 |
|---|---|---|
| 认出是谁在写 | core `provenance.rs`：`Actor`（应用 / CLI / MCP / 脚本 / 同步 / 外部），按环境变量认 Agent（`CLAUDECODE`、`CODEX_*`、`CURSOR_*`……，`QUIET_ACTOR` 可显式指定），MCP 取 `clientInfo.name` | 完成 |
| Git 历史 | core `git_history.rs`：`find` / `History::open` / `init`、`commit`（全量，blob 按大小和修改时间缓存在 `quiet-stat-<库>.json`）、`commit_paths`（只看给定文件）、`log`（我们的 + 用户的）、`changes`、`revert`（又改过的列为冲突，`take` 强制还原）、`conflict`（冲突条要的三份内容）、`Choices`、`decide`、`author_of` | 完成 |
| CLI | `Session::commit` 只对这次写到的文件夹、只看这次写到的文件，前后各提交一次；`quiet git on|off|always on|off|status`、`quiet log [DOC]`、`quiet revert COMMIT [--take PATH]… [--dry-run]`；没开历史时输出提示 | 完成 |
| 应用：首次提示、停笔提交、改动记录视图、撤回按钮、设置开关 | `timeline.rs`（app.rs 只接线）；设置侧栏的「改动记录」在有文件夹有历史时才出现，「总是初始化」开关在设置 › Agent；提示只对 CLI / MCP 记下的 Agent 写入（`Choices::asks`）出现，一个文件夹一次运行最多问一次，同步、导入、iCloud 等认不出来源的写入不问 | 完成 |
| 应用：编辑中被外部改的合并 | core `Store::save_editor_since` → `merge_outside`（按块 `merge3`，两边原文各存一个版本，冲突记录 `Conflict::outside`）、`Core::take_revision`（合并结果作为一步撤销）；应用、数据表的笔记、CLI 的写入都走它，不再弹「保存失败」；冲突条措辞「这一段 Claude Code 也改了」/ 保留我的 / 用 X 的 / 都保留 | 完成 |
| 截图 | `tools/harness/agent_history.py`：提示、合并后的冲突条、改动记录；`agent_history_split.py`：同一篇开在两栏，冲突条两栏都出、一栏解决两栏都消失 | 完成 |
| 改动记录的显示 | 提交信息存英文加 `Quiet: start/edit/outside`（撤回看 `Revert:`，`git_history::Kind`），标题按界面语言和文档标题现生成（改了「周报」/ Changed “周报”，多篇「改了 3 篇」）；Agent 头像是实心圆，按名字取色，和评论栏用同一套（`Avatar::tinted`），「你」用账号头像；撤回按钮只在悬停或选中的行上出现。没有历史的文件夹也记 Agent 最后一次保存（`<data>/writers/`），冲突条照样能写出是谁改的 | 完成 |
