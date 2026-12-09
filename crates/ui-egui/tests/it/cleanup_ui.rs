//! Headless UI test of the Text panel's Cleanup tab and the timeline bands: suggestions listed
//! with their reason, accepted from the list, shown on the timeline, and cut with Apply.
//!
//! Set `FILMCRAFT_UI_SNAPSHOT_DIR=<dir>` to also render the window offscreen with wgpu and write
//! `cleanup-*.png` there; without it no GPU is needed.

use std::sync::mpsc::{Sender, channel};

use egui_kittest::Harness;
use filmcraft_engine::Session;
use filmcraft_ui_egui::FilmcraftApp;
use filmcraft_ui_egui::control::ControlRequest;
use serde_json::{Value, json};

struct Driver {
    harness: Harness<'static, FilmcraftApp>,
    tx: Sender<ControlRequest>,
    snapshots: Option<std::path::PathBuf>,
}

impl Driver {
    fn demo() -> Self {
        let mut session = Session::default();
        session.execute("file.openDemoProject", json!({})).expect("demo project");
        let (tx, rx) = channel();
        let app = FilmcraftApp::new(session).with_control(rx);
        let snapshots = std::env::var_os("FILMCRAFT_UI_SNAPSHOT_DIR").map(std::path::PathBuf::from);
        let mut b = Harness::builder().with_size(egui::vec2(1600.0, 980.0)).with_max_steps(10_000);
        if snapshots.is_some() {
            b = b.wgpu();
        }
        let harness = b.build_eframe(move |_cc| app);
        let mut d = Driver { harness, tx, snapshots };
        d.frames(4);
        d
    }

    fn frames(&mut self, n: usize) {
        for _ in 0..n {
            let ctx = self.harness.ctx.clone();
            let mut raw = std::mem::take(self.harness.input_mut());
            eframe::App::raw_input_hook(self.harness.state_mut(), &ctx, &mut raw);
            *self.harness.input_mut() = raw;
            self.harness.step();
        }
    }

    fn ok(&mut self, method: &str, params: Value) -> Value {
        let (req, reply) = ControlRequest::new(method, params.clone());
        self.tx.send(req).unwrap();
        for _ in 0..600 {
            self.frames(1);
            if let Ok(v) = reply.try_recv() {
                assert_eq!(v["ok"], json!(true), "{method} {params} failed: {v}");
                return v["result"].clone();
            }
        }
        panic!("no reply to {method} {params}");
    }

    fn ids(&mut self, prefix: &str) -> Vec<String> {
        let v = self.ok("ui.elements", json!({"prefix": prefix}));
        v.as_array().unwrap().iter().filter_map(|e| e["id"].as_str().map(str::to_string)).collect()
    }

    fn snapshot(&mut self, name: &str) {
        let Some(dir) = self.snapshots.clone() else { return };
        self.frames(2);
        match self.harness.render() {
            Ok(img) => {
                std::fs::create_dir_all(&dir).unwrap();
                img.save(dir.join(format!("cleanup-{name}.png"))).unwrap();
            }
            Err(e) => eprintln!("snapshot {name} skipped: {e}"),
        }
    }
}

#[test]
fn cleanup_tab_reviews_and_cuts_suggestions() {
    let mut d = Driver::demo();
    d.ok("ui.set", json!({"workspace": "Captions and Graphics"}));
    d.frames(2);
    d.ok("ui.click", json!({"id": "text.tab.Cleanup"}));
    d.frames(3);
    assert!(d.ids("text.cleanup.row.").is_empty());
    assert_eq!(d.ids("text.cleanup.findPauses"), vec!["text.cleanup.findPauses".to_string()]);

    // a transcript with a long pause and a screen-sharing complaint
    let mut probe = Session::default();
    probe.execute("file.openDemoProject", json!({})).unwrap();
    let a = probe.active_sequence().unwrap().audio_tracks[0].items[0].clone();
    let tk = |s: f64| a.source_in.0 + (s * filmcraft_time::TICKS_PER_SECOND as f64) as i64;
    let words: Vec<Value> = [("Hallo", 0.1, 0.5), ("Ich", 3.0, 3.2), ("kann", 3.2, 3.4), ("nicht", 3.4, 3.6), ("teilen.", 3.6, 3.9), ("Weiter.", 4.1, 4.5)]
        .iter()
        .map(|(w, s, e)| json!({"text": w, "start": tk(*s), "end": tk(*e)}))
        .collect();
    d.ok("engine.execute", json!({"command": "transcript.set", "params": {"item": a.item.0, "transcript": {"language": "de", "words": words}}}));
    d.ok(
        "engine.execute",
        json!({"command": "cleanup.suggest", "params": {"suggestions": [{"from": 1, "to": 4, "category": "technical", "reason": "Bildschirmfreigabe klappt nicht"}]}}),
    );
    d.frames(2);
    // the demo picture moves, so Find Pauses may keep its silences; it must run without an error
    d.harness.state_mut().ui.cleanup_min_seconds = 2.0;
    d.ok("ui.click", json!({"id": "text.cleanup.findPauses"}));
    d.frames(3);
    let rows = d.ids("text.cleanup.row.");
    assert!(!rows.is_empty(), "the technical range: {rows:?}");
    assert!(d.harness.state().ui.status.is_empty(), "{}", d.harness.state().ui.status);
    assert!(!d.ids("timeline.cleanup.").is_empty(), "bands on the timeline");
    d.snapshot("list");

    // accept the technical one in the list, then cut
    let l = d.ok("engine.execute", json!({"command": "cleanup.list", "params": {}}));
    let tech = l["suggestions"].as_array().unwrap().iter().find(|x| x["category"] == "technical").unwrap()["id"].as_u64().unwrap();
    d.ok("ui.click", json!({"id": format!("text.cleanup.accept.{tech}")}));
    d.frames(3);
    let before = d.harness.state().session.active_sequence().unwrap().duration();
    d.ok("ui.click", json!({"id": "text.cleanup.apply"}));
    d.frames(3);
    let after = d.harness.state().session.active_sequence().unwrap().duration();
    assert!(after < before, "the accepted range was cut");
    let r = d.ok("engine.execute", json!({"command": "transcript.inspect", "params": {}}));
    let left: Vec<&str> = r["words"].as_array().unwrap().iter().filter_map(|w| w["text"].as_str()).collect();
    assert_eq!(left, ["Hallo", "Weiter."]);
    d.snapshot("applied");
}

#[test]
fn a_google_meet_transcript_imports_and_feeds_the_cleanup_tab() {
    let mut d = Driver::demo();
    d.ok("ui.set", json!({"workspace": "Captions and Graphics"}));
    d.frames(2);
    d.ok("ui.click", json!({"id": "text.tab.Cleanup"}));
    d.frames(3);
    assert_eq!(d.ids("text.cleanup.importMeet"), vec!["text.cleanup.importMeet".to_string()], "without a transcript the tab offers the Meet import");

    let text = "Session – Transkript\nTeilnehmer\nAnna, Ben\nTranskript\n### 00:00:00\nAnna: Hallo zusammen, ich kann meinen Bildschirm nicht teilen.\nBen: Warte kurz, ich schaue.\n### Besprechung beendet nach 00:00:05 👋\n";
    let r = d.ok("engine.execute", json!({"command": "transcript.importMeet", "params": {"text": text, "align": false}}));
    assert!(r["words"].as_u64().unwrap() > 0, "{r}");
    assert_eq!(r["speakers"].as_array().map(Vec::len), Some(2), "{r}");
    d.frames(3);
    assert!(d.ids("text.cleanup.importMeet").is_empty(), "with a transcript the import button goes away");
    let t = d.ok("engine.execute", json!({"command": "cleanup.transcript", "params": {}}));
    assert!(t["words"].as_u64().unwrap() > 0, "{t}");
}
