//! The document sync against a real host in a temp directory: typing racing backend patches must
//! leave the backend text, the editor text and the saved bytes in agreement.

use ide_core::{DocId, IdeEvent, IdeResult, TextEdit};
use ide_gpui::edit::docsync::{DocSync, Request};
use ide_host::{Host, HostConfig, ops};
use ide_workspace::DocumentInfo;
use std::path::Path;
use std::sync::Arc;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

const W: &str = "main";

enum Msg {
    Event(IdeEvent),
    Edited(IdeResult<u32>),
    Snapshot(IdeResult<DocumentInfo>),
}

struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }
    fn text(&mut self) -> String {
        const PIECES: [&str; 8] = ["a", "xy", "Привет", "😀", "\n", "é", " ", "𝄞z"];
        (0..self.below(3)).map(|_| PIECES[self.below(PIECES.len())]).collect()
    }
}

struct Rig {
    host: Arc<Host>,
    rx: UnboundedReceiver<Msg>,
    tx: tokio::sync::mpsc::UnboundedSender<Msg>,
    doc: DocId,
    sync: DocSync,
    editor: String,
    busy: bool,
    rng: Rng,
}

impl Rig {
    async fn open(dir: &Path, file: &Path, seed: u64) -> Rig {
        let (tx, rx) = unbounded_channel();
        let sink_tx = tx.clone();
        let sink: ide_core::SharedSink = Arc::new(move |e| {
            sink_tx.send(Msg::Event(e)).ok();
        });
        let host = Arc::new(Host::new(HostConfig {
            config_dir: dir.join("config"),
            data_dir: dir.join("data"),
            local_data_dir: dir.join("data"),
            languages: Arc::new(ide_language::LanguageRegistry::load(None).unwrap()),
            syntax: Arc::default(),
            sink_for: Box::new(move |_| sink.clone()),
            owner: |w| w,
            runtime: tokio::runtime::Handle::current(),
            project_environment: false,
        }));
        ops::project::open_project(&host, W, dir.join("project")).await.unwrap();
        let info = ops::doc::doc_open(&host, W, file.to_path_buf()).await.unwrap();
        Rig {
            host,
            rx,
            tx,
            doc: info.id,
            sync: DocSync::new(&info.text, info.version),
            editor: info.text,
            busy: false,
            rng: Rng(seed),
        }
    }

    fn type_locally(&mut self) {
        let chars: Vec<usize> = self.editor.char_indices().map(|c| c.0).chain([self.editor.len()]).collect();
        let a = self.rng.below(chars.len());
        let b = (a + self.rng.below(3)).min(chars.len() - 1);
        let (start, end) = (chars[a], chars[b]);
        let insert = self.rng.text();
        self.editor.replace_range(start..end, &insert);
        self.sync.local_edit(start, end, &insert);
    }

    fn patch_from_backend(&mut self) {
        let project = self.host.project(W).unwrap();
        let text = project.documents.text_snapshot(self.doc).unwrap().text;
        let lines = text.split('\n').count();
        let line = self.rng.below(lines) as u32;
        let range = ide_core::Range::new(ide_core::Pos::new(line, 0), ide_core::Pos::new(line, 0));
        let edit = TextEdit { range, new_text: format!("«{}»", self.rng.text().replace('\n', "")) };
        project.documents.apply_edits(self.doc, &[edit]).unwrap();
    }

    fn pump(&mut self) {
        if self.busy {
            return;
        }
        let Some(request) = self.sync.next_request() else { return };
        self.busy = true;
        let (host, tx, doc) = (self.host.clone(), self.tx.clone(), self.doc);
        tokio::spawn(async move {
            let msg = match request {
                Request::Edit { base_version, changes } => {
                    Msg::Edited(ops::doc::doc_edit(&host, W, doc, base_version, changes).await)
                }
                Request::Snapshot => Msg::Snapshot(ops::doc::doc_snapshot(&host, W, doc).await),
            };
            tx.send(msg).ok();
        });
    }

    fn drain(&mut self) {
        while let Ok(msg) = self.rx.try_recv() {
            let replaces = match msg {
                Msg::Event(IdeEvent::DocPatched { doc, base_version, version, changes, .. }) if doc == self.doc => {
                    self.sync.patch(base_version, version, ide_core::ChangeSet { changes })
                }
                Msg::Event(_) => Vec::new(),
                Msg::Edited(r) => {
                    self.busy = false;
                    match r {
                        Ok(v) => self.sync.edit_ok(v),
                        Err(e) => {
                            self.sync.edit_failed(e.kind, e.message);
                            Vec::new()
                        }
                    }
                }
                Msg::Snapshot(r) => {
                    self.busy = false;
                    let info = r.unwrap();
                    self.sync.snapshot(&info.text, info.version)
                }
            };
            for r in replaces {
                self.editor.replace_range(r.start..r.end, &r.text);
                assert!(!self.sync.local_edit(r.start, r.end, &r.text));
            }
            assert_eq!(self.sync.text(), self.editor);
        }
    }

    async fn settle(&mut self) {
        for _ in 0..2000 {
            self.drain();
            self.pump();
            if self.sync.is_idle() && !self.busy {
                self.drain();
                if self.sync.is_idle() {
                    return;
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(2)).await;
        }
        panic!("sync did not settle: {:?}", self.sync.failure());
    }

    async fn run(&mut self, steps: usize) {
        for _ in 0..steps {
            match self.rng.below(6) {
                0..=2 => self.type_locally(),
                3 => self.patch_from_backend(),
                4 => self.pump(),
                _ => tokio::task::yield_now().await,
            }
            self.drain();
        }
        self.settle().await;
    }
}

async fn round(name: &str, bytes: &[u8], expect: impl Fn(&str) -> Vec<u8>) {
    for seed in 1..=8 {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        let file = project.join(name);
        std::fs::write(&file, bytes).unwrap();
        let mut rig = Rig::open(dir.path(), &file, seed).await;
        rig.run(150).await;
        let backend = rig.host.project(W).unwrap().documents.text_snapshot(rig.doc).unwrap().text;
        assert_eq!(backend, rig.editor, "seed {seed}");
        ops::doc::doc_save(&rig.host, W, rig.doc).await.unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), expect(&rig.editor), "seed {seed}");
        rig.host.close_project_detached(W);
        rig.host.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn lf_text_round_trips() {
    round("a.txt", "héllo\nпривет 😀\nend\n".as_bytes(), |t| t.as_bytes().to_vec()).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn crlf_survives_a_round_trip() {
    round("b.txt", "one\r\nдва\r\n😀\r\n".as_bytes(), |t| t.replace('\n', "\r\n").into_bytes()).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn bom_survives_a_round_trip() {
    let mut bytes = vec![0xEF, 0xBB, 0xBF];
    bytes.extend_from_slice("bom\nтекст\n".as_bytes());
    round("c.txt", &bytes, |t| [&[0xEF, 0xBB, 0xBF][..], t.as_bytes()].concat()).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_unexplained_version_gap_recovers_through_a_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    let file = project.join("d.txt");
    std::fs::write(&file, "start\n").unwrap();
    let mut rig = Rig::open(dir.path(), &file, 5).await;
    // The backend moves on without the editor hearing of it: the next edit is refused as stale.
    let project = rig.host.project(W).unwrap();
    project
        .documents
        .apply_edits(
            rig.doc,
            &[TextEdit {
                range: ide_core::Range::new(ide_core::Pos::new(0, 0), ide_core::Pos::new(0, 0)),
                new_text: "X".into(),
            }],
        )
        .unwrap();
    while rig.rx.try_recv().is_ok() {}
    rig.editor.push('!');
    rig.sync.local_edit(6, 6, "!");
    rig.settle().await;
    let backend = project.documents.text_snapshot(rig.doc).unwrap().text;
    assert_eq!(backend, rig.editor);
    assert!(backend.contains('!'));
}
