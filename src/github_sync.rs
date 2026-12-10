//! Settings and one desktop sync loop, shared by every window.

use crate::{app::Workspace, design::{self, Button, Field, Item, Label, Notice}, input::TextField, settings::{group, tr}, shared_store::SharedStore};
use fdl_core::remote::{Error, engine::Outcome, github_desktop::{Binding, repository}};
use gpui::{prelude::*, *};
use std::time::{Duration, Instant};

pub(crate) struct GithubSync {
    binding: Option<Binding>,
    selected: Option<String>,
    repo: Entity<TextField>,
    token: Entity<TextField>,
    busy: bool,
    merge: bool,
    confirm_disconnect: bool,
    paused: bool,
    due: Instant,
    status: Option<SyncStatus>,
    warnings: Vec<String>,
}
impl Global for GithubSync {}

enum SyncStatus { Notice(String), Success(String) }

const POLL: Duration = Duration::from_secs(120);
const IDLE: Duration = Duration::from_secs(8);

pub(crate) fn init(cx: &mut App) {
    let loaded = Binding::load();
    let status = loaded.as_ref().err().map(|e| SyncStatus::Notice(error(e)));
    let binding = loaded.ok().flatten();
    let repo = cx.new(|cx| {
        let mut f = TextField::new("https://github.com/owner/notes", cx);
        if let Some(b) = &binding { f.set_text(&b.repo, cx) }
        f
    });
    let token = cx.new(|cx| TextField::password("github_pat_…", cx));
    cx.set_global(GithubSync { binding, selected: None, repo, token, busy: false, merge: false, confirm_disconnect: false,
        paused: false, due: Instant::now() + IDLE, status, warnings: vec![] });
    cx.spawn(async move |cx| loop {
        cx.background_executor().timer(Duration::from_secs(2)).await;
        cx.update(|cx| {
            let s = cx.global::<GithubSync>();
            if s.binding.as_ref().is_some_and(|b| b.auto) && !s.busy && !s.merge && !s.paused && Instant::now() >= s.due {
                start_sync(false, cx)
            }
        });
    }).detach();
}

pub(crate) fn saved(key: &str, cx: &mut App) {
    if let Some(s) = cx.try_global::<GithubSync>() && s.binding.as_ref().is_some_and(|b| b.auto && b.key == key) {
        cx.global_mut::<GithubSync>().due = Instant::now() + IDLE;
    }
}

fn error(e: &Error) -> String {
    match e {
        Error::Auth(m) if m == "repository is public" => tr("这个仓库是公开的。请在 GitHub 仓库的 Settings → Danger Zone 将可见性改为 Private，再重试。", "This repository is public. In the repository’s Settings → Danger Zone, change its visibility to Private, then retry.").into(),
        Error::Auth(m) if m == "repository is internal" => tr("这是组织内部仓库（Internal），不是私有仓库（Private）。请选择私有仓库。", "This repository is Internal, not Private. Choose a private repository.").into(),
        Error::Auth(m) if m == "repository visibility unverified" => tr("GitHub 返回的仓库信息不足以确认它是私有仓库。没有上传笔记。请确认仓库地址和可见性后重试。", "GitHub’s response did not confirm that the repository is private. No notes were uploaded. Check the repository address and visibility, then retry.").into(),
        Error::Auth(m) if m == "repository is archived" => tr("这个仓库已归档，无法写入。请解除归档或更换私有仓库。", "This repository is archived and cannot be written to. Unarchive it or choose another private repository.").into(),
        Error::Auth(m) if m == "repository must allow writes" => tr("仓库是私有的，但当前连接没有写权限。请检查仓库写权限及令牌的 Contents 读写权限。", "The repository is private, but this connection cannot write to it. Check repository write access and the token’s Contents read/write permission.").into(),
        Error::Auth(m) if m == "fine-grained token required" => tr("请输入以 github_pat_ 开头的细粒度令牌。", "Enter a fine-grained token beginning with github_pat_.").into(),
        Error::Auth(_) | Error::NotFound(_) => tr("无法访问仓库。请检查地址、令牌有效期和 Contents 读写权限。", "Cannot access the repository. Check the address, token expiry and Contents read/write permission.").into(),
        Error::Offline(_) => tr("无法连接 GitHub。请检查网络和代理设置。", "Cannot reach GitHub. Check your network and proxy.").into(),
        Error::RateLimited { .. } => tr("GitHub 限制了请求频率，请稍后重试。", "GitHub is rate limiting requests. Try again later.").into(),
        Error::Local(m) if m == "Quiet Cloud already syncs this folder" => tr("此文件夹已开启 Quiet 云同步，请先关掉它。", "This folder already uses Quiet Cloud. Turn it off first.").into(),
        Error::Local(m) if m == "a local file changed during sync" => tr("同步过程中本地文件有变化，已保留本地修改。请重试。", "A local file changed during sync and was left intact. Please retry.").into(),
        e => format!("{} ({e})", tr("同步未完成", "Sync did not finish")),
    }
}

fn connect(selected: Option<String>, cx: &mut App) {
    let s = cx.global::<GithubSync>();
    if s.busy { return }
    let old = s.binding.clone();
    let Some(key) = old.as_ref().map(|b| b.key.clone()).or(selected) else { return };
    let Some(path) = cx.global::<SharedStore>().top_path(&key) else { return };
    let Some(repo) = old.as_ref().map(|b| b.repo.clone()).or_else(|| repository(&s.repo.read(cx).text)) else {
        cx.global_mut::<GithubSync>().status = Some(SyncStatus::Notice(tr("请输入 GitHub 仓库地址，例如 owner/notes。", "Enter a GitHub repository, for example owner/notes.").into()));
        return
    };
    let secret = s.token.clone();
    let token = secret.read(cx).text.trim().to_string();
    secret.update(cx, |f, cx| f.set_text("", cx));
    let s = cx.global_mut::<GithubSync>();
    s.busy = true;
    s.status = Some(SyncStatus::Notice(tr("正在检查 GitHub 仓库…", "Checking GitHub repository…").into()));
    let task = cx.background_spawn(async move { Binding::bind(&key, &path, &repo, &token, old.as_ref()) });
    cx.spawn(async move |cx| {
        let result = task.await;
        let _ = cx.update(|cx| {
            let s = cx.global_mut::<GithubSync>();
            s.busy = false;
            match result {
                Ok(b) => {
                    s.binding = Some(b);
                    s.paused = false;
                    s.due = Instant::now() + IDLE;
                    s.status = Some(SyncStatus::Notice(tr("仓库已绑定。点「立即同步」开始。", "Repository connected. Choose Sync now to begin.").into()));
                }
                Err(e) => s.status = Some(SyncStatus::Notice(error(&e))),
            }
        });
    }).detach();
}

fn start_sync(merge: bool, cx: &mut App) {
    let s = cx.global::<GithubSync>();
    if s.busy { return }
    let Some(binding) = s.binding.clone() else { return };
    let shared = cx.global::<SharedStore>();
    if shared.file_task_busy() { return }
    let Some(path) = shared.top_folders().into_iter().find_map(|(key, _, path, err)| (key == binding.key && err.is_none()).then_some(path)) else {
        let s = cx.global_mut::<GithubSync>();
        s.due = Instant::now() + POLL;
        s.status = Some(SyncStatus::Notice(tr("本地文件夹未打开。请重新添加该文件夹。", "The local folder is not open. Add it again before syncing.").into()));
        return
    };
    let s = cx.global_mut::<GithubSync>();
    s.busy = true;
    s.status = Some(SyncStatus::Notice(tr("正在同步…", "Syncing…").into()));
    s.due = Instant::now() + POLL;
    let task = cx.background_spawn(async move { binding.sync(&path, merge) });
    cx.spawn(async move |cx| {
        let result = task.await;
        let _ = cx.update(|cx| {
            let s = cx.global_mut::<GithubSync>();
            s.busy = false;
            match result {
                Ok(out) => report(s, out),
                Err(e) => {
                    s.paused = matches!(e, Error::Auth(_) | Error::NotFound(_));
                    if matches!(e, Error::RateLimited { .. }) { s.due = Instant::now() + Duration::from_secs(600); }
                    s.status = Some(SyncStatus::Notice(error(&e)));
                }
            }
        });
    }).detach();
}

fn report(s: &mut GithubSync, out: Outcome) {
    s.merge = out.needs_choice;
    s.paused = false;
    let clean = out.conflicts.is_empty() && out.too_large.is_empty() && out.skipped.is_empty();
    let message = if out.needs_choice {
        tr("两边都有笔记。请使用空白本地文件夹下载，或选择「合并后同步」，同名冲突会另存副本。", "Both sides contain notes. Use an empty local folder to download, or merge and sync; conflicts become copies.").into()
    } else if out.uploaded.is_empty() && out.downloaded.is_empty() && clean {
        tr("已是最新。", "Up to date.").into()
    } else {
        crate::localized_format!("已同步：上传 {} 项，下载 {} 项。", "Synced: {} uploaded, {} downloaded.", out.uploaded.len(), out.downloaded.len())
    };
    s.status = Some(if !out.needs_choice && clean { SyncStatus::Success(message) } else { SyncStatus::Notice(message) });
    for (_, p, _) in out.conflicts {
        let note = crate::localized_format!("已保留冲突副本：{}", "Conflict copy kept: {}", p);
        if !s.warnings.contains(&note) { s.warnings.push(note) }
    }
    for (p, _) in out.too_large {
        let note = crate::localized_format!("超过 25 MiB，未上传：{}", "Over 25 MiB, not uploaded: {}", p);
        if !s.warnings.contains(&note) { s.warnings.push(note) }
    }
    for p in out.skipped {
        let note = crate::localized_format!("文件名不兼容，未同步：{}", "Incompatible name, not synced: {}", p);
        if !s.warnings.contains(&note) { s.warnings.push(note) }
    }
}

fn toggle_auto(cx: &mut App) {
    let s = cx.global_mut::<GithubSync>();
    if s.busy { return }
    if let Some(mut b) = s.binding.clone() {
        b.auto = !b.auto;
        match b.save() {
            Ok(()) => { s.binding = Some(b); s.due = Instant::now() + IDLE; }
            Err(e) => s.status = Some(SyncStatus::Notice(error(&e))),
        }
    }
}

fn disconnect(cx: &mut App) {
    let s = cx.global_mut::<GithubSync>();
    if s.busy { return }
    let Some(b) = s.binding.clone() else { return };
    s.busy = true;
    let task = cx.background_spawn(async move { b.disconnect() });
    cx.spawn(async move |cx| {
        let result = task.await;
        let _ = cx.update(|cx| {
            let s = cx.global_mut::<GithubSync>();
            s.busy = false;
            s.confirm_disconnect = false;
            match result {
                Ok(()) => { s.binding = None; s.merge = false; s.warnings.clear(); s.status = Some(SyncStatus::Notice(tr("已断开。没有删除本地文件或 GitHub 仓库。", "Disconnected. No local files or GitHub repositories were deleted.").into())); }
                Err(e) => s.status = Some(SyncStatus::Notice(error(&e))),
            }
        });
    }).detach();
}

impl Workspace {
    pub(crate) fn github_section(&self, cx: &mut Context<Self>) -> Div {
        let tops = self.store.top_folders();
        let s = cx.global::<GithubSync>();
        let busy = s.busy;
        let selected = s.selected.clone().filter(|k| tops.iter().any(|(key, _, _, err)| key == k && err.is_none()));
        // Require a deliberate choice if there is more than one folder.
        let selected = selected.or_else(|| (tops.len() == 1 && tops[0].3.is_none()).then(|| tops[0].0.clone()));
        let g = design::geo();
        let mut content = div().px(px(g.item_px)).py(px(g.item_py)).flex().flex_col().gap(px(g.label_gap))
            .child(div().child(crate::ui::ui_para(tr("同步整个所选笔记文件夹和其中的图片、附件。GitHub 会保留提交历史。", "Syncs the selected notebook folder, its images and attachments. GitHub keeps commit history."))));
        if let Some(b) = &s.binding {
            let folder = tops.iter().find(|(k, _, _, _)| k == &b.key).map_or(tr("文件夹未打开", "Folder not open"), |(_, name, _, _)| name);
            content = content.child(Label::new(format!("{folder} · {}", b.repo)))
                .child(Item::new(tr("自动同步", "Automatic sync")).description(Some(tr("保存后稍等片刻上传，应用打开时定期拉取。", "Uploads shortly after saving and checks for remote changes while the app is open.")))
                    .child(Button::outline("github-auto").label(if b.auto { tr("已开启", "On") } else { tr("已关闭", "Off") }).disabled(busy).on_click(|_, _, cx| toggle_auto(cx))))
                .child(div().flex().flex_wrap().gap(px(g.label_gap))
                    .child(Button::primary("github-sync-now").label(tr("立即同步", "Sync now")).disabled(busy || s.merge)
                        .on_click(cx.listener(|w, _, _, cx| { if w.flush(cx) { start_sync(false, cx); } })))
                    .when(s.merge, |d| d.child(Button::primary("github-merge").label(tr("合并后同步", "Merge and sync")).disabled(busy)
                        .on_click(cx.listener(|w, _, _, cx| { if w.flush(cx) { start_sync(true, cx); } }))))
                    .child(Button::outline("github-disconnect").label(tr("断开连接…", "Disconnect…")).disabled(busy)
                        .on_click(|_, _, cx| cx.global_mut::<GithubSync>().confirm_disconnect = true)))
                .when(s.confirm_disconnect, |d| d.child(Notice::new(tr("断开只移除此电脑上的绑定和令牌，不删除笔记。", "Disconnecting removes the local connection and token, not your notes."))
                    .action(Button::destructive("github-disconnect-ok").label(tr("断开", "Disconnect")).disabled(busy).on_click(|_, _, cx| disconnect(cx)))
                    .action(Button::outline("github-disconnect-cancel").label(tr("取消", "Cancel")).disabled(busy).on_click(|_, _, cx| cx.global_mut::<GithubSync>().confirm_disconnect = false))));
        } else {
            content = content.child(Label::new(tr("选择要同步的本地文件夹", "Choose a local folder")))
                .child(div().flex().flex_wrap().gap(px(g.label_gap)).children(tops.into_iter().filter(|t| t.3.is_none()).map(|(key, name, _, _)| {
                    let picked = selected.as_ref() == Some(&key);
                    Button::outline(SharedString::from(format!("github-folder-{key}"))).label(name).selected(picked).disabled(busy)
                        .on_click(move |_, _, cx| cx.global_mut::<GithubSync>().selected = Some(key.clone()))
                })))
                .child(Label::new(tr("GitHub 私有仓库地址", "Private GitHub repository")))
                .child(Field::new("github-repo").child(div().w_full().child(s.repo.clone())));
        }
        let updating = s.binding.is_some();
        content = content.child(Label::new(tr("细粒度访问令牌（Contents：读写）", "Fine-grained token (Contents: read and write)")))
            .child(Field::new("github-token").child(div().w_full().child(s.token.clone())))
            .child(div().flex().child(Button::outline("github-bind").label(if updating { tr("更新令牌", "Update token") } else { tr("绑定仓库", "Connect repository") })
                .disabled(busy || (!updating && selected.is_none())).on_click(move |_, _, cx| connect(selected.clone(), cx))))
            .children(s.status.as_ref().map(|s| match s {
                SyncStatus::Notice(t) => Notice::new(t.clone()),
                SyncStatus::Success(t) => Notice::new(t.clone()).success(),
            }))
            .children(s.warnings.iter().rev().take(10).map(|m| Notice::new(m.clone())))
            .when(!s.warnings.is_empty(), |d| d.child(div().flex().child(Button::outline("github-clear-warnings").label(tr("清除提示", "Clear notices"))
                .on_click(|_, _, cx| cx.global_mut::<GithubSync>().warnings.clear()))));
        group("github-sync", Some(tr("GitHub 私有仓库同步", "GitHub private repository sync")), vec![content.into_any_element()])
    }
}
