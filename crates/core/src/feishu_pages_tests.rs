use super::*;
use crate::remote::feishu::engine::{TreeOptions, sync_tree};
use crate::remote::feishu::fake::{FakeFeishu, paragraphs};
use crate::remote::feishu::state::StateDir;
use crate::remote::feishu::{Anchor, FeishuTree, Op, Parent};

struct T { dir: std::path::PathBuf, f: FakeFeishu, p: StorePages, st: StateDir, root: Parent }

impl Drop for T { fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.dir); } }

fn token() -> String { uuid::Uuid::new_v4().to_string() }

impl T {
    fn new() -> T {
        let dir = std::env::temp_dir().join(format!("quiet-feishu-pages-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let store = Store::open_at(dir.clone()).unwrap();
        let st = StateDir::new(&dir, "dev", "k");
        T { f: FakeFeishu::new(), p: StorePages::new(store), st, root: Parent::Wiki { space: "s".into(), node: String::new() }, dir }
    }
    fn sync(&self) -> crate::remote::feishu::engine::TreeOutcome {
        sync_tree(&self.f, &self.f, &self.p, &self.st, &self.root, &TreeOptions { now: 1, token: &token, progress: &|_, _| {}, delete_on_feishu: false, assets: None }).unwrap()
    }
    fn page(&self, title: &str) -> Option<Page> { self.p.list().unwrap().into_iter().find(|p| p.title == title) }
    fn feishu_page(&self, parent: &str, title: &str, ps: &[&str]) -> crate::remote::feishu::Node {
        let n = FeishuTree::create(&self.f, &self.root, parent, title).unwrap();
        let ids = self.f.tagged(&n.obj).unwrap();
        if !ps.is_empty() { self.f.other(&n.obj, &[Op::Insert { at: Anchor::Start(ids.doc_id), xml: ps.iter().map(|p| format!("<p>{p}</p>")).collect() }]).unwrap(); }
        n
    }
}

#[test]
fn a_wiki_comes_down_into_the_folder_and_goes_back_up() {
    let t = T::new();
    let plan = t.feishu_page("", "计划", &["第一段"]);
    t.feishu_page(&plan.token, "子页", &["子页的段"]);
    let o = t.sync();
    assert_eq!(o.pulled, 2, "{o:?}");
    let p = t.page("计划").unwrap();
    let kid = t.page("子页").unwrap();
    assert_eq!(kid.parent, p.id, "a node with children is a folder whose 正文 is its document");
    assert_eq!(p.link.as_ref().unwrap().node, plan.token);
    let text = String::from_utf8(t.p.read(&p.id).unwrap().unwrap()).unwrap();
    assert!(text.contains("第一段"), "{text}");
    // Nothing more the next time.
    let o = t.sync();
    assert_eq!((o.pulled, o.pushed, o.docs), (0, 0, 0), "{o:?}");
    // A page written here goes up.
    let id = t.p.create("", "本地的", paragraphs("本地的", &["这里写的"]).as_bytes()).unwrap();
    let o = t.sync();
    assert_eq!(o.pushed, 1, "{o:?}");
    let node = t.f.all_nodes(&t.root).into_iter().find(|n| n.title == "本地的").unwrap();
    assert!(t.f.xml(&node.obj).unwrap().contains("这里写的"));
    assert_eq!(t.page("本地的").unwrap().id, id);
    // Renamed on Feishu: renamed here.
    FeishuTree::rename(&t.f, &t.root, &node, "改名了").unwrap();
    t.sync();
    assert!(t.page("改名了").is_some());
}

#[test]
fn the_connection_lives_in_the_folder_metadata() {
    let t = T::new();
    assert_eq!(crate::store::feishu_connection(&t.dir), None);
    let c = crate::remote::feishu::state::Connection { url: "https://x.feishu.cn/wiki/abc".into(), ..Default::default() };
    crate::store::save_feishu_connection(&t.dir, Some(&c)).unwrap();
    assert_eq!(crate::store::feishu_connection(&t.dir), Some(c));
    crate::store::save_feishu_connection(&t.dir, None).unwrap();
    assert_eq!(crate::store::feishu_connection(&t.dir), None);
}
