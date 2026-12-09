//! Document-side writing drawer. The provider sees only the listed sources,
//! and a response streams into its own document.
use fdl_core::writing_ai::{self as api, Connection, Error, ImageSource, Input, Mode, Profile, Profiles, Source, VisionImage};
use fdl_core::vfs::PathExt as _;
use gpui::{prelude::FluentBuilder, *};

use crate::app::{View, Workspace};
use crate::design::{Button, ButtonSize, Checkbox, Field, FieldSize, Label, MenuItem, Notice, Segment, Segmented, Separator, Spinner, Textarea, color};
use crate::input::{TextField, TextFieldEvent};
use crate::model::{Block, BlockId, BlockKind, Document, RichText};
use crate::settings::tr;
use crate::ui::{TipExt as _, ui_para};

const MAX_REFERENCES: usize = 8;
const PANE_W: f32 = 360.;

fn image_slot(number: usize) -> String { format!("⟦QUIET_ORIGINAL_IMAGE_{number}⟧") }

fn writing_source_text(doc: &Document) -> String {
    let mut parts = Vec::new();
    let mut image = 0usize;
    doc.for_each_block(|block| {
        if matches!(block.kind, BlockKind::Image { .. }) {
            image += 1;
            parts.push(image_slot(image));
        } else {
            let text = block.text.plain_text();
            if !text.trim().is_empty() { parts.push(text); }
        }
    });
    parts.join("\n\n")
}

fn restore_image_slots(parsed: Vec<Block>, images: &[Block]) -> Vec<Block> {
    let mut placed = vec![false; images.len()];
    let mut blocks = Vec::new();
    for block in parsed {
        let marker = block.text.plain_text().trim().to_owned();
        if let Some(i) = (0..images.len()).find(|i| marker == image_slot(*i + 1)) {
            if !placed[i] {
                placed[i] = true;
                blocks.push(images[i].clone());
            }
        } else {
            blocks.push(block);
        }
    }
    // If the model omits a slot, preserve its image rather than dropping it.
    for (i, image) in images.iter().enumerate() {
        if !placed[i] { blocks.push(image.clone()); }
    }
    blocks
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Pick { Template, Reference }

#[derive(Clone)]
enum Template { Email, Note(String) }

pub(crate) struct WritingRun {
    doc: String,
    editor: EntityId,
    generation: u64,
    images: Vec<Block>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl Drop for WritingRun {
    fn drop(&mut self) { self.stop.store(true, std::sync::atomic::Ordering::Relaxed); }
}

enum StreamEvent { Text(String), End(Result<(), Error>) }

pub(crate) struct Writing {
    doc: String,
    mode: Mode,
    selection_only: bool,
    picked: Option<Pick>,
    reference_ids: Vec<String>,
    selected_images: std::collections::HashMap<BlockId, String>,
    template: Template,
    instructions: [Entity<TextField>; 3],
    search: Entity<TextField>,
    address: Entity<TextField>,
    model: Entity<TextField>,
    profile_name: Entity<TextField>,
    secret: Entity<TextField>,
    profiles: Profiles,
    editing: Profile,
    stored_key: bool,
    secret_revision: u64,
    configuring: bool,
    testing: bool,
    tested: Option<(Profile, u64, Result<(), Error>)>,
    error: Option<String>,
}

fn field(input: &Entity<TextField>, id: &'static str, window: &Window, cx: &App) -> Field {
    Field::new(id).sized(FieldSize::Sm).focused(input.read(cx).is_focused(window)).child(input.clone())
}

fn caption(text: impl Into<SharedString>) -> Div {
    div().text_size(px(12.)).line_height(px(18.)).text_color(color::muted_foreground()).child(ui_para(text))
}

fn sec(text: &'static str) -> Label { Label::new(text) }

fn builtin_prompt(mode: Mode) -> &'static str {
    match mode {
        Mode::Continue => tr("承接当前笔记的主题和语气，只写后续内容，不重复前文。优先写清结论和下一步，语言简洁。缺少依据的内容直接略过。",
            "Continue the note in its existing tone. Write only what comes next, without repeating it. Keep conclusions and next steps clear and concise. Omit unsupported details."),
        Mode::Polish => tr("保留原意和事实，理顺段落，去掉重复和口语化表达。语言简洁、自然，不添加原文没有的结论。保留必要的标题和列表。",
            "Preserve the meaning and facts. Improve the flow, cut repetition and overly casual wording, and keep the language natural and concise. Keep useful headings and lists; don't add new conclusions."),
        Mode::Template => tr("照选中模板的标题层级、编号和段落顺序写。用当前笔记和参考资料填内容，不照搬模板里的示例。语言简洁、正式；缺失的信息直接略过。",
            "Follow the selected template's headings, numbering and section order. Fill it from the current note and references, without copying examples. Keep it concise and professional. Omit missing details."),
    }
}

fn error_message(err: Error) -> String {
    match err {
        Error::Address => tr("API 地址须使用 HTTPS，本机服务可以使用 HTTP。", "Use an HTTPS API URL; HTTP is allowed for loopback services.").into(),
        Error::Model => tr("请填写服务商提供的模型名称。", "Enter the model ID from your provider.").into(),
        Error::Key => tr("没有找到这个 API 地址的密钥，请先粘贴 API Key。", "No key found for this API URL. Paste an API key first.").into(),
        Error::Status(401) => tr("HTTP 401：服务拒绝了 API Key，请检查是否填错、失效，或和 API 地址不匹配。", "HTTP 401: the service rejected the API key. Check that it is valid for this URL.").into(),
        Error::Status(403) => tr("HTTP 403：服务不允许这个请求，请检查项目、密钥权限和模型访问权限。", "HTTP 403: the request was forbidden. Check project, key and model access.").into(),
        Error::Storage => tr("无法保存设置或访问系统凭据管理器。也可以确认系统凭据服务是否启用。", "Couldn't save settings or access the system credential store.").into(),
        Error::TooMuch => tr("参考内容过长，请选中一段文字或减少参考笔记。", "The sources are too long. Select a passage or remove references.").into(),
        Error::Network => tr("连接模型服务失败或超时，请检查 API 地址和网络。", "Couldn't reach the model service. Check the API URL and connection.").into(),
        Error::Status(404) => tr("API 地址或模型不存在。请检查填写的地址和模型名。", "The API route or model was not found. Check the URL and model ID.").into(),
        Error::Quota => tr("API 余额或额度不足（429）。请检查服务商的 API 账单和余额；重试不会恢复额度。", "API credits or quota exhausted (429). Check your provider's API billing and balance; retrying won't restore quota.").into(),
        Error::SpendLimit => tr("已达到 API 用量或支出上限（429）。请检查组织、项目或密钥的限额。", "API usage or spend limit reached (429). Check your organization, project or key limits.").into(),
        Error::RateLimited => tr("请求太频繁，服务临时限流（429）。请等一会儿再试。", "Temporary rate limit (429). Wait a little before retrying.").into(),
        Error::Status(429) => tr("服务返回 HTTP 429，但未说明是限流还是额度问题。请检查服务商的 API 用量和账单。", "HTTP 429: the service didn't specify whether it was throttling or quota. Check provider usage and billing.").into(),
        Error::Status(status) => crate::localized_format!("模型服务返回 HTTP {}", "Model service returned HTTP {}", status),
        Error::Interrupted => tr("生成中断，已经收到的内容会保留在新文档。", "Generation was interrupted. Text received so far stays in the new document.").into(),
        Error::OutputLimit => tr("已达到输出长度限制，已保留生成的部分。", "The output limit was reached. The generated portion was kept.").into(),
        Error::ImageRead(n) => crate::localized_format!("读不到图 {}，请取消勾选或重新加入这张图。", "Couldn't read image {}. Deselect it or add it again.", n),
        Error::ImageFormat(n) => crate::localized_format!("图 {} 不是可识别的 PNG、JPEG、GIF 或 WebP。", "Image {} is not a supported PNG, JPEG, GIF, or WebP.", n),
        Error::ImageSize(n) => crate::localized_format!("图 {} 太大，请缩小图片后再试。", "Image {} is too large. Resize it and try again.", n),
        Error::ImageBudget => tr("选中的图片太多或总大小超限，请减少图片。", "Too many images or total image size is over the limit. Select fewer images.").into(),
        Error::ImagesRejected(status) => crate::localized_format!("服务拒绝了带图请求（HTTP {}）。请确认模型支持图片输入，或减少图片后再试。", "The provider rejected the image request (HTTP {}). Check that the model supports images or select fewer images.", status),
        Error::Empty => tr("没有可用的输入，或模型没有返回草稿。", "The input or the model's draft is empty.").into(),
    }
}

fn note_source(doc: Document) -> Source {
    Source { title: crate::model::display_title(&doc.title.plain_text()), text: doc.plain_text() }
}

fn vision_source(src: &str) -> Option<ImageSource> {
    if src.starts_with("data:image/") { return Some(ImageSource::Data(src.into())) }
    let path = if src.starts_with("https://") || src.starts_with("http://") {
        crate::editor::image::cached_remote(src)?
    } else {
        crate::markdown::file_url(src).unwrap_or_else(|| std::path::PathBuf::from(src))
    };
    (path.fs_is_absolute() && path.fs_is_file()).then_some(ImageSource::File(path))
}

impl Writing {
    fn instruction(&self) -> &Entity<TextField> { &self.instructions[self.mode.index()] }

    fn edited_profile(&self, cx: &App) -> Profile {
        let model = self.model.read(cx).text.trim();
        let name = self.profile_name.read(cx).text.trim();
        Profile { id: self.editing.id.clone(), name: if name.is_empty() { model } else { name }.into(),
            connection: Connection { base: self.address.read(cx).text.trim().into(), model: model.into() } }
    }

    fn active(&self) -> Option<&Profile> { self.profiles.items.iter().find(|p| p.id == self.profiles.active) }

    fn set_editor(&mut self, profile: Profile, cx: &mut Context<Workspace>) {
        self.stored_key = api::key_ready(&profile);
        self.profile_name.update(cx, |f, cx| f.set_text(&profile.name, cx));
        self.address.update(cx, |f, cx| f.set_text(&profile.connection.base, cx));
        self.model.update(cx, |f, cx| f.set_text(&profile.connection.model, cx));
        self.secret.update(cx, |f, cx| f.set_text("", cx));
        self.editing = profile;
        self.tested = None;
        self.error = None;
    }
}

impl Workspace {
    pub(crate) fn writing_open(&self) -> bool {
        self.view == View::Doc && self.ai_writing.as_ref().is_some_and(|s| self.current.as_deref() == Some(&s.doc))
    }

    pub(crate) fn toggle_writing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.writing_open() { self.close_writing(window, cx); return }
        let Some(doc) = self.current.clone() else { return };
        self.close_history(cx);
        let Some(editor) = self.editor.clone() else { return };
        let s = &editor.read(cx).core;
        let has_selection = s.block_sel.is_none() && s.cell_sel.is_none() && !s.sel.is_collapsed();
        editor.update(cx, |e, cx| if e.comments_shown() { e.toggle_comments(window, cx); });
        let profiles = api::load_profiles();
        let editing = profiles.items.iter().find(|p| p.id == profiles.active).cloned().unwrap_or_default();
        let stored_key = api::key_ready(&editing);
        let secret = cx.new(|cx| TextField::password(tr("输入或粘贴 API Key", "Enter or paste API key"), cx));
        cx.subscribe(&secret, |w, _, ev: &TextFieldEvent, cx| {
            if matches!(ev, TextFieldEvent::Changed) && let Some(s) = &mut w.ai_writing {
                s.secret_revision = s.secret_revision.wrapping_add(1);
                s.tested = None;
                cx.notify();
            }
        }).detach();
        let input = |placeholder: &'static str, text: &str, cx: &mut Context<Self>| {
            let field = cx.new(|cx| { let mut f = TextField::new(placeholder, cx); f.set_text(text, cx); f });
            cx.observe(&field, |_, _, cx| cx.notify()).detach();
            cx.subscribe_in(&field, window, |w, _, event, window, cx| {
                if matches!(event, TextFieldEvent::Cancel) && w.writing_open() { w.close_writing(window, cx); }
            }).detach();
            field
        };
        let instructions = [Mode::Continue, Mode::Polish, Mode::Template].map(|mode| {
            let saved = api::load_prompt(mode);
            let field = input(tr("输入本次写作要求", "Enter instructions for this draft"), saved.as_deref().unwrap_or_else(|| builtin_prompt(mode)), cx);
            field.update(cx, |f, _| { f.multiline = true; f.wrap = true; f.max_len = Some(4000); });
            field
        });
        self.ai_writing = Some(Writing {
            doc, mode: Mode::Continue, selection_only: has_selection, picked: None, reference_ids: Vec::new(), selected_images: Default::default(),
            template: Template::Email, instructions,
            search: input(tr("搜索笔记标题", "Search note titles"), "", cx),
            address: input("https://api.openai.com/v1", &editing.connection.base, cx),
            model: input(tr("服务商的模型名称", "Model ID from your provider"), &editing.connection.model, cx),
            profile_name: input(tr("例如：工作 / 私人", "For example: Work / Personal"), &editing.name, cx),
            secret, profiles, editing, stored_key, secret_revision: 0, configuring: !stored_key, testing: false, tested: None, error: None,
        });
        cx.notify();
    }

    fn close_writing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ai_writing = None;
        if let Some(e) = &self.editor { window.focus(&e.read(cx).focus.clone(), cx); }
        cx.notify();
    }

    fn writing_config(&mut self, cx: &mut Context<Self>) {
        let Some(s) = &mut self.ai_writing else { return };
        if s.testing { return }
        s.configuring = !s.configuring;
        let profile = s.active().cloned().unwrap_or_default();
        s.set_editor(profile, cx);
        cx.notify();
    }

    fn writing_profile(&mut self, id: Option<&str>, cx: &mut Context<Self>) {
        let Some(s) = &mut self.ai_writing else { return };
        if s.testing { return }
        if let Some(id) = id {
            match api::select_profile(id) {
                Ok(list) => {
                    if let Some(selected) = list.items.iter().find(|p| p.id == id).cloned() { s.set_editor(selected, cx); }
                    s.profiles = list;
                }
                Err(err) => s.error = Some(error_message(err)),
            }
        } else { s.set_editor(Profile::default(), cx); }
        cx.notify();
    }

    fn save_writing_config(&mut self, cx: &mut Context<Self>) {
        let Some(s) = &mut self.ai_writing else { return };
        if s.testing { return }
        let profile = s.edited_profile(cx);
        let key = s.secret.read(cx).text.trim();
        match api::save_profile(&profile, (!key.is_empty()).then_some(key)) {
            Ok(list) => { s.profiles = list; s.set_editor(profile, cx); s.configuring = false; }
            Err(err) => s.error = Some(error_message(err)),
        }
        cx.notify();
    }

    fn remove_writing_profile(&mut self, cx: &mut Context<Self>) {
        let Some(s) = &mut self.ai_writing else { return };
        if s.testing { return }
        match api::remove_profile(&s.editing.id) {
            Ok(list) => {
                s.profiles = list;
                let profile = s.active().cloned().unwrap_or_default();
                s.set_editor(profile, cx);
            }
            Err(err) => s.error = Some(error_message(err)),
        }
        cx.notify();
    }

    fn test_writing_connection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(s) = &mut self.ai_writing else { return };
        if s.testing { return }
        let profile = s.edited_profile(cx);
        let key = s.secret.read(cx).text.trim().to_string();
        let staged = !key.is_empty();
        let revision = s.secret_revision;
        let panel = s.search.entity_id();
        s.testing = true;
        s.tested = None;
        s.error = None;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let checked = profile.clone();
            let result = cx.background_executor().spawn(async move { api::probe(&checked, staged.then_some(key.as_str())) }).await;
            let _ = this.update(cx, |w, cx| {
                let Some(s) = &mut w.ai_writing else { return };
                if s.search.entity_id() != panel { return }
                s.testing = false;
                s.tested = Some((profile, revision, result));
                cx.notify();
            });
        }).detach();
    }

    fn writing_pick(&mut self, pick: Pick, window: &mut Window, cx: &mut Context<Self>) {
        let Some(s) = &mut self.ai_writing else { return };
        s.picked = (s.picked != Some(pick)).then_some(pick);
        if s.picked.is_some() {
            s.search.update(cx, |f, cx| f.set_text("", cx));
            window.focus(&s.search.read(cx).focus_handle(cx), cx);
        }
        cx.notify();
    }

    fn writing_pick_note(&mut self, mode: Pick, id: String, cx: &mut Context<Self>) {
        let Some(s) = &mut self.ai_writing else { return };
        match mode {
            Pick::Template => { s.reference_ids.retain(|r| r != &id); s.template = Template::Note(id); }
            Pick::Reference if !s.reference_ids.contains(&id) && s.reference_ids.len() < MAX_REFERENCES => s.reference_ids.push(id),
            Pick::Reference => {}
        }
        s.picked = None;
        cx.notify();
    }

    fn writing_inputs(&self, s: &Writing, cx: &App) -> Result<Input, &'static str> {
        let Some(ed) = self.editor.as_ref() else { return Err(tr("当前文档已关闭。", "The document was closed.")) };
        let core = &ed.read(cx).core;
        let selected_text = || {
            (core.block_sel.is_none() && core.cell_sel.is_none() && !core.sel.is_collapsed()).then(|| core.selected_text()).filter(|text| !text.trim().is_empty())
        };
        let current = Source {
            title: crate::model::display_title(&core.doc.title.plain_text()),
            text: if s.selection_only { selected_text().ok_or_else(|| tr("请先选中要作为参考的文字，或改为使用当前页。", "Select some text first, or use the whole current page."))? }
                else { writing_source_text(&core.doc) },
        };
        let load = |id: &str| self.store.load(id).map_err(|_| tr("有参考笔记或模板无法读取，请重新选择。", "A reference or template could not be read. Choose it again."));
        let template = if s.mode != Mode::Template { None } else {
            Some(match &s.template {
                Template::Email => Source {
                    title: tr("客户跟进邮件", "Customer follow-up email").into(),
                    text: tr("主题：概括来意\n称呼：称呼收件人\n正文：简要回顾沟通内容，列出约定事项和下一步\n结尾：礼貌收束，署名",
                        "Subject: summarize the purpose\nGreeting: address the recipient\nBody: briefly recap the discussion, agreements, and next steps\nClose: courteous sign-off and signature").into(),
                },
                Template::Note(id) => {
                    let doc = load(id)?;
                    Source { title: crate::model::display_title(&doc.title.plain_text()),
                        text: fdl_core::markdown::export(&doc, &Default::default()).text }
                }
            })
        };
        let references = s.reference_ids.iter().map(|id| load(id).map(note_source)).collect::<Result<Vec<_>, _>>()?;
        Ok(Input { current, has_images: false, template, references, instructions: s.instruction().read(cx).text.clone() })
    }

    fn writing_images(&self, id: &str, cx: &App) -> Vec<(BlockId, Block)> {
        let Some(ed) = self.editor.as_ref() else { return Vec::new() };
        let file = self.store.file_path(id);
        let top = self.entries.iter().find(|e| e.id == id).and_then(|e| self.store.top_path(&e.top));
        let beside = file.as_deref().and_then(std::path::Path::parent);
        let markdown = self.store.is_markdown(id);
        api::draft_images(&ed.read(cx).core.doc, |src| {
            if src.contains(':') || fdl_core::paths::is_absolute_anywhere(src) { return None }
            let local = || beside.map(|p| fdl_core::paths::resolve(src, p)).filter(|p| p.fs_is_file());
            let library = || top.as_deref().and_then(|p| crate::store::image_path_in(p, src)).filter(|p| p.fs_is_file());
            let path = if markdown { local().or_else(library) } else { library().or_else(local) }?;
            Some(path.to_string_lossy().into_owned())
        })
    }

    fn writing_image_picker(&self, s: &Writing, cx: &mut Context<Self>) -> Option<AnyElement> {
        let images = self.writing_images(&s.doc, cx);
        if images.is_empty() { return None }
        let count = s.selected_images.len();
        let rows = images.into_iter().enumerate().filter_map(|(i, (id, block))| {
            let BlockKind::Image { src, caption: label, .. } = block.kind else { return None };
            let source = vision_source(&src);
            let selected = s.selected_images.get(&id) == Some(&src);
            let enabled = selected || (source.is_some() && count < api::MAX_IMAGES);
            let thumb = div().size(px(28.)).flex_none().overflow_hidden().rounded(px(crate::design::R - 2.)).bg(color::muted())
                .flex().items_center().justify_center().child(match source {
                    Some(ImageSource::File(path)) => crate::editor::image::picture(&path, 48.).size_full().object_fit(ObjectFit::Contain).into_any_element(),
                    _ => crate::design::icon("image-broken", 16., color::muted_foreground()).into_any_element(),
                });
            let title = label.filter(|s| !s.trim().is_empty()).map_or_else(|| crate::localized_format!("图片 {}", "Image {}", i + 1), |s| {
                crate::localized_format!("图 {} · {}", "Image {} · {}", i + 1, s)
            });
            Some(MenuItem::new(("ai-vision-image", id.0)).label(title).disabled(!enabled)
                .leading(div().flex().items_center().gap(px(8.)).child(Checkbox::new(selected).disabled(!enabled)).child(thumb))
                .on_click(cx.listener(move |w, _, _, cx| if let Some(s) = &mut w.ai_writing {
                    if s.selected_images.get(&id) == Some(&src) { s.selected_images.remove(&id); }
                    else if s.selected_images.len() < api::MAX_IMAGES { s.selected_images.insert(id, src.clone()); }
                    s.error = None;
                    cx.notify();
                })))
        });
        Some(div().flex().flex_col().gap(px(5.))
            .child(div().flex().items_center().justify_between()
                .child(sec(tr("让 AI 识别原文图片", "Let AI read source images")))
                .child(caption(crate::localized_format!("已选 {} 张", "{} selected", count))))
            .child(div().id("ai-image-choices").max_h(px(146.)).overflow_y_scroll().flex().flex_col().gap(px(3.)).children(rows))
            .child(caption(tr("默认不发送图片。只发送勾选的图；未加载或超过数量上限的图片不能勾选。", "Images aren't sent by default. Only checked images are sent; unloaded images and those over the selection limit cannot be checked.")))
            .into_any_element())
    }

    fn save_writing_prompt(&mut self, cx: &mut Context<Self>) {
        let Some(s) = &self.ai_writing else { return };
        let text = &s.instruction().read(cx).text;
        let custom = (text != builtin_prompt(s.mode)).then_some(text.as_str());
        match api::save_prompt(s.mode, custom) {
            Ok(()) => self.show_toast(tr("已保存此模式的默认提示词", "Default prompt saved for this mode"), cx),
            Err(err) => self.show_toast_kind(crate::ui::ToastKind::Error, &error_message(err), cx),
        }
    }

    fn reset_writing_prompt(&mut self, cx: &mut Context<Self>) {
        let Some(s) = &self.ai_writing else { return };
        s.instruction().update(cx, |field, cx| field.set_text(builtin_prompt(s.mode), cx));
        cx.notify();
    }

    fn generate_writing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.writing_open() || self.preview.is_some() || self.ai_run.is_some() { return }
        let Some(s) = self.ai_writing.as_ref() else { return };
        let Some(profile) = s.active().cloned() else { return };
        if !api::key_ready(&profile) {
            if let Some(s) = &mut self.ai_writing { s.stored_key = false; s.configuring = true; s.error = Some(error_message(Error::Key)); }
            cx.notify();
            return
        }
        let mode = s.mode;
        let mut input = match self.writing_inputs(s, cx) {
            Ok(input) => input,
            Err(message) => {
                if let Some(s) = &mut self.ai_writing { s.error = Some(message.into()); }
                cx.notify();
                return
            }
        };
        let images = self.writing_images(&s.doc, cx);
        let selected: Vec<_> = images.iter().enumerate().filter_map(|(i, (id, block))| {
            let BlockKind::Image { src, caption, .. } = &block.kind else { return None };
            if s.selected_images.get(id) != Some(src) { return None }
            Some(VisionImage { number: i + 1, caption: caption.clone(), source: vision_source(src)? })
        }).collect();
        if selected.len() != s.selected_images.len() {
            if let Some(s) = &mut self.ai_writing {
                s.selected_images.clear();
                s.error = Some(tr("部分原图已变化或读不到，请重新勾选后再生成。", "Some source images changed or are unavailable. Select them again before generating.").into());
            }
            cx.notify();
            return
        }
        if selected.is_empty() && input.current.text.trim().is_empty() && !images.is_empty() {
            if let Some(s) = &mut self.ai_writing {
                s.error = Some(tr("原页没有可读正文，请勾选要让 AI 识别的图片。", "The source has no text. Select the images you want the model to read.").into());
            }
            cx.notify();
            return
        }
        let images: Vec<_> = images.into_iter().map(|(_, block)| block).collect();
        let parent = self.creation_parent().or_else(|| {
            self.entries.iter().find(|e| e.id == s.doc).filter(|e| self.store.top_path(&e.top).is_some())
                .map(|e| crate::shared_store::top_row(&e.top))
        });
        input.has_images = !images.is_empty();
        if !self.save_before(cx, |w, window, cx| w.generate_writing(window, cx)) { return }
        let title = crate::localized_format!("{} - AI 草稿", "{} - AI draft", input.current.title);
        let doc = Document { title: RichText::plain(title), ..Default::default() };
        let before = self.store.track_file_changes();
        let id = match self.store.create_from_in(&doc, parent.as_deref()) {
            Ok(id) => id,
            Err(_) => {
                if let Some(s) = &mut self.ai_writing { s.error = Some(tr("无法创建草稿文档。", "Couldn't create the draft document.").into()); }
                cx.notify();
                return
            }
        };
        self.entries.set(self.store.list());
        self.sort();
        self.reveal_in_tree(&id);
        self.remember_files(before, tr("新建 AI 草稿", "Create AI draft"));
        self.new_tab(Some(id.clone()), true, window, cx);
        let Some(editor) = self.editor.as_ref().filter(|_| self.current.as_deref() == Some(&id)) else { return };
        self.ai_writing = None;
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.ai_run = Some(WritingRun { doc: id, editor: editor.entity_id(), generation: editor.read(cx).core.generation, images, stop: stop.clone() });
        let (tx, rx) = std::sync::mpsc::channel();
        let flag = stop.clone();
        cx.background_executor().spawn(async move {
            let result = api::stream(&profile, mode, &input, &selected, |text| !flag.load(std::sync::atomic::Ordering::Relaxed) && tx.send(StreamEvent::Text(text.into())).is_ok());
            let _ = tx.send(StreamEvent::End(result));
        }).detach();
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let mut text = String::new();
            loop {
                cx.background_executor().timer(std::time::Duration::from_millis(90)).await;
                let old = text.len();
                let mut end = None;
                loop {
                    match rx.try_recv() {
                        Ok(StreamEvent::Text(chunk)) => text.push_str(&chunk),
                        Ok(StreamEvent::End(result)) => { end = Some(result); break; }
                        Err(std::sync::mpsc::TryRecvError::Empty) => break,
                        Err(_) => { end = Some(Err(Error::Interrupted)); break; }
                    }
                }
                let next = this.update_in(cx, |w, window, cx| {
                    if !w.ai_run.as_ref().is_some_and(|run| std::sync::Arc::ptr_eq(&stop, &run.stop)) { return false }
                    if w.current.as_deref() != w.ai_run.as_ref().map(|run| run.doc.as_str()) {
                        w.stop_writing_run(cx);
                        return false
                    }
                    if old != text.len() && !w.write_streamed_text(&text, window, cx) {
                        w.stop_writing_run(cx);
                        return false
                    }
                    if let Some(end) = end {
                        w.ai_run = None;
                        let _ = w.flush(cx);
                        match end {
                            Ok(()) => w.show_toast(tr("已生成新文档", "New AI document generated"), cx),
                            Err(err) => w.show_toast_kind(crate::ui::ToastKind::Error, &error_message(err), cx),
                        }
                        cx.notify();
                        false
                    } else { true }
                }).ok();
                if next != Some(true) { break }
            }
        }).detach();
    }

    fn write_streamed_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(run) = &mut self.ai_run else { return false };
        let Some(editor) = self.editor.clone().filter(|e| e.entity_id() == run.editor) else { return false };
        let generation = run.generation;
        let next = editor.update(cx, |ed, cx| {
            if ed.read_only || ed.preview || ed.core.generation != generation { return None }
            let mut doc = ed.core.doc.clone();
            let prose = api::strip_placeholders(text);
            doc.blocks = restore_image_slots(crate::paste::markdown_to_blocks(&prose, Default::default()), &run.images);
            let last = doc.blocks.last().map(|b| b.id);
            ed.core.replace_document(doc);
            if let Some(last) = last { ed.core.caret_to_end_of(last); }
            ed.changed(window, cx);
            Some(ed.core.generation)
        });
        if let Some(next) = next {
            if let Some(run) = &mut self.ai_run { run.generation = next; }
            true
        } else { false }
    }

    fn stop_writing_run(&mut self, cx: &mut Context<Self>) {
        let Some(run) = self.ai_run.take() else { return };
        let current = self.current.as_deref() == Some(&run.doc);
        drop(run);
        if current { let _ = self.flush(cx); }
        self.show_toast(tr("已停止生成，保留已收到的内容", "Stopped generating; received text was kept"), cx);
        cx.notify();
    }

    pub(crate) fn writing_banner(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.ai_run.as_ref().filter(|r| self.current.as_deref() == Some(&r.doc))?;
        Some(div().flex_none().h(px(38.)).px(px(14.)).flex().items_center().gap(px(8.)).bg(color::muted())
            .child(Spinner::new(12.))
            .child(div().flex_1().text_size(px(13.)).child(tr("AI 正在写入新文档…", "AI is writing into this new document…")))
            .child(Button::outline("ai-stop").sized(ButtonSize::Xs).label(tr("停止生成", "Stop generating"))
                .on_click(cx.listener(|w, _, _, cx| w.stop_writing_run(cx))))
            .into_any_element())
    }

    fn writing_config_panel(&self, s: &Writing, window: &Window, cx: &mut Context<Self>) -> Div {
        let entered = !s.secret.read(cx).text.is_empty();
        let key_status = if entered { tr("已输入新密钥，保存后生效", "New key entered; save to apply") }
            else if s.stored_key && s.address.read(cx).text.trim() == s.editing.connection.base { tr("此连接已有保存的密钥；留空不变", "This connection has a saved key. Leave blank to keep it.") }
            else { tr("尚未配置 API Key", "No API key configured") };
        let options = s.profiles.items.iter().map(|p| {
            let id = p.id.clone();
            MenuItem::new(SharedString::from(format!("ai-profile-{id}"))).label(p.name.clone()).selected(s.editing.id == id).disabled(s.testing)
                .on_click(cx.listener(move |w, _, _, cx| w.writing_profile(Some(&id), cx)))
        });
        div().flex().flex_col().gap(px(8.))
            .child(sec(tr("已保存的连接", "Saved connections")))
            .children(options)
            .child(Button::outline("ai-add-profile").sized(ButtonSize::Sm).icon("plus").disabled(s.testing)
                .label(tr("添加连接", "Add connection")).on_click(cx.listener(|w, _, _, cx| w.writing_profile(None, cx))))
            .child(Separator::new())
            .child(sec(tr("连接名称", "Connection name"))).child(field(&s.profile_name, "ai-name-box", window, cx))
            .child(sec(tr("API 地址", "API URL"))).child(field(&s.address, "ai-url-box", window, cx))
            .child(sec(tr("模型名称", "Model ID"))).child(field(&s.model, "ai-model-box", window, cx))
            .child(sec("API Key")).child(field(&s.secret, "ai-key-box", window, cx)).child(caption(key_status))
            .child(div().flex().flex_wrap().gap(px(6.))
                .child(Button::outline("ai-test-connection").sized(ButtonSize::Sm).disabled(s.testing)
                    .when(s.testing, |b| b.child(Spinner::new(12.)))
                    .label(if s.testing { tr("正在测试…", "Testing…") } else { tr("测试连接", "Test connection") })
                    .on_click(cx.listener(|w, _, window, cx| w.test_writing_connection(window, cx))))
                .child(Button::primary("ai-save-connection").sized(ButtonSize::Sm).disabled(s.testing).label(tr("保存连接", "Save connection"))
                    .on_click(cx.listener(|w, _, _, cx| w.save_writing_config(cx)))))
            .when(s.profiles.items.iter().any(|p| p.id == s.editing.id), |d| d.child(Button::ghost("ai-remove-profile").sized(ButtonSize::Sm).disabled(s.testing)
                .label(tr("删除此连接及密钥", "Remove this connection and key")).on_click(cx.listener(|w, _, _, cx| w.remove_writing_profile(cx)))))
            .child(caption(tr("测试只发送一条短消息，不读取笔记，可能产生少量 API 用量。", "The test sends one short message, no notes. It may incur a small API charge.")))
            .children(s.tested.as_ref().filter(|(p, revision, _)| p == &s.edited_profile(cx) && *revision == s.secret_revision).map(|(_, _, result)| match result {
                Ok(()) => Notice::new(tr("连接成功，所选模型已返回响应。", "Connection successful. The selected model replied.")).plain(),
                Err(e) => Notice::new(error_message(*e)).plain(),
            }))
    }

    pub(crate) fn render_writing(&self, width: f32, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let s = self.ai_writing.as_ref().filter(|_| self.writing_open() && self.history.is_none())?;
        let name = |id: &str| self.entries.iter().find(|e| e.id == id).map(|e| crate::model::display_title(&e.title))
            .unwrap_or_else(|| tr("笔记已移除", "Note removed").into());
        let modes = [(Mode::Continue, tr("续写", "Continue")), (Mode::Polish, tr("润色", "Polish")), (Mode::Template, tr("套用模板", "Use template"))];
        let header = div().flex_none().h(px(48.)).px(px(14.)).flex().items_center().gap(px(4.))
            .child(div().flex_1().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).child(tr("AI 写作", "AI writing")))
            .child(Button::ghost("ai-config").sized(ButtonSize::Xs).icon("settings-gear").selected(s.configuring)
                .tip(tr("连接设置", "Connection settings"), None).on_click(cx.listener(|w, _, _, cx| w.writing_config(cx))))
            .child(Button::ghost("ai-close").sized(ButtonSize::Xs).icon("x")
                .tip(tr("关闭 AI 写作", "Close AI writing"), None).on_click(cx.listener(|w, _, window, cx| w.close_writing(window, cx))));
        let picker = s.picked.map(|pick| {
            let query = s.search.read(cx).text.trim().to_lowercase();
            let mut results = div().flex().flex_col().gap(px(1.));
            if pick == Pick::Template {
                results = results.child(MenuItem::new("ai-default-email").label(tr("使用内置客户跟进邮件模板", "Use built-in follow-up email template"))
                    .on_click(cx.listener(|w, _, _, cx| if let Some(s) = &mut w.ai_writing { s.template = Template::Email; s.picked = None; cx.notify(); })));
            }
            let mut shown = 0;
            for e in self.entries.iter().filter(|e| e.meta.folder.is_none() && e.meta.kind.is_doc() && e.id != s.doc
                && (pick != Pick::Reference || !s.reference_ids.contains(&e.id))
                && (query.is_empty() || e.title.to_lowercase().contains(&query))).take(12) {
                let id = e.id.clone();
                shown += 1;
                results = results.child(MenuItem::new(SharedString::from(format!("ai-note-option-{id}"))).label(name(&id))
                    .on_click(cx.listener(move |w, _, _, cx| w.writing_pick_note(pick, id.clone(), cx))));
            }
            div().flex().flex_col().gap(px(6.)).child(field(&s.search, "ai-search-box", window, cx))
                .child(results).when(shown == 0, |d| d.child(caption(tr("没有匹配的笔记", "No matching notes"))))
        });
        let (template_picker, reference_picker) = if s.picked == Some(Pick::Template) { (picker, None) } else { (None, picker) };
        let body = if s.configuring { self.writing_config_panel(s, window, cx) } else {
            let refs = s.reference_ids.iter().map(|id| {
                let label = name(id);
                let id = id.clone();
                div().flex().items_center().justify_between().gap(px(8.))
                    .child(div().flex_1().min_w_0().overflow_hidden().whitespace_nowrap().text_ellipsis().child(label))
                    .child(Button::ghost(SharedString::from(format!("ai-use-format-{id}"))).sized(ButtonSize::Xs)
                        .label(tr("按此格式写", "Use as template"))
                        .on_click(cx.listener({ let id = id.clone(); move |w, _, _, cx| if let Some(s) = &mut w.ai_writing {
                            s.mode = Mode::Template; s.template = Template::Note(id.clone()); s.reference_ids.retain(|r| r != &id); s.picked = None; cx.notify();
                        } })))
                    .child(Button::ghost(SharedString::from(format!("ai-remove-{id}"))).sized(ButtonSize::Xs).icon("x")
                        .tip(tr("移除参考资料", "Remove reference"), None)
                        .on_click(cx.listener(move |w, _, _, cx| if let Some(s) = &mut w.ai_writing { s.reference_ids.retain(|x| x != &id); cx.notify(); })))
            });
            div().flex().flex_col().gap(px(10.))
                .child(Segmented::new().named("ai-writing-modes").children(modes.into_iter().enumerate().map(|(i, (mode, label))| {
                    Segment::new(("ai-writing-mode", i), label).selected(s.mode == mode)
                        .on_click(cx.listener(move |w, _, _, cx| if let Some(s) = &mut w.ai_writing { s.mode = mode; s.picked = None; cx.notify(); }))
                })))
                .when(s.mode == Mode::Template, |d| d.child(div().flex().flex_col().gap(px(5.))
                    .child(sec(tr("模板", "Template")))
                    .child(Field::select_value("ai-template", match &s.template { Template::Email => tr("客户跟进邮件", "Customer follow-up email").into(), Template::Note(id) => name(id) })
                        .on_click(cx.listener(|w, _, window, cx| w.writing_pick(Pick::Template, window, cx))))
                    .children(template_picker)))
                .child(Separator::new())
                .child(sec(tr("参考资料", "Sources")))
                .child(caption(crate::localized_format!("当前页 · {}", "Current page · {}", name(&s.doc))))
                .child(MenuItem::new("ai-selection-scope").leading(Checkbox::new(s.selection_only)).label(tr("只使用当前选中文本", "Only use selected text"))
                    .on_click(cx.listener(|w, _, _, cx| if let Some(s) = &mut w.ai_writing { s.selection_only = !s.selection_only; cx.notify(); })))
                .children(refs)
                .child(Button::outline("ai-add-ref").sized(ButtonSize::Sm).icon("plus")
                    .label(tr("添加参考笔记", "Add reference note")).disabled(s.reference_ids.len() >= MAX_REFERENCES)
                    .on_click(cx.listener(|w, _, window, cx| w.writing_pick(Pick::Reference, window, cx))))
                .children(reference_picker)
                .children(self.writing_image_picker(s, cx))
                .child(sec(tr("提示词", "Prompt")))
                .child({
                    let h = crate::design::scroll::handle("ai-instruction-box");
                    Textarea::new("ai-instruction-box").focused(s.instruction().read(cx).is_focused(window))
                        .max_h(px(180.)).overflow_y_scroll().track_scroll(&h).relative().flex().items_start()
                        .child(s.instruction().clone())
                        .child(crate::design::scroll::bar("ai-instruction-box", &h, crate::design::geo().area_r))
                })
                .child(div().flex().flex_wrap().gap(px(6.))
                    .child(Button::outline("ai-prompt-save").sized(ButtonSize::Xs).label(tr("设为我的默认", "Save as my default"))
                        .on_click(cx.listener(|w, _, _, cx| w.save_writing_prompt(cx))))
                    .child(Button::ghost("ai-prompt-reset").sized(ButtonSize::Xs).label(tr("恢复内置", "Restore built-in"))
                        .on_click(cx.listener(|w, _, _, cx| w.reset_writing_prompt(cx)))))
                .child(caption(tr("每种写作方式有自己的提示词。改动只在当前抽屉生效，设为默认后下次会预填。", "Each mode has its own prompt. Edits stay in this drawer unless you save them as the default.")))
                .children(s.active().map(|p| caption(crate::localized_format!("使用连接 · {}", "Connection · {}", p.name))))
                .child(caption(tr("只发送列出的文本和勾选的图片。生成结果写入新文档，原图仍会随新文档保留。", "Only the listed text and checked images are sent. Results go in a new document and the original images are kept there.")))
                .child(Button::primary("ai-generate").sized(ButtonSize::Sm).disabled(!s.stored_key || s.active().is_none() || self.ai_run.is_some())
                    .label(tr("生成到新文档", "Generate in a new document"))
                    .on_click(cx.listener(|w, _, window, cx| w.generate_writing(window, cx))))
        };
        let narrow = width < crate::app::DOC_MIN_W + PANE_W;
        Some(div().id("ai-writing").w(px(PANE_W.min(width))).h_full().flex_none().flex().flex_col().bg(color::background())
            .border_l_1().border_color(color::border())
            .when(narrow, |d| d.absolute().top_0().bottom_0().right_0().shadow(crate::design::shadow::frame()))
            .child(header).child(Separator::new())
            .child(div().id("ai-writing-scroll").overflow_y_scroll().flex_1().min_h_0().px(px(14.)).py(px(12.))
                .flex().flex_col().gap(px(12.)).child(body)
                .children(s.error.as_ref().map(|err| Notice::new(err.clone()).plain())))
            .into_any_element())
    }
}
