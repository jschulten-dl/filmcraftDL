use serde_json::{Value, json};

use crate::Session;
use filmcraft_project::{Transcript, Word};
use filmcraft_time::Tick;

/// The demo project with a transcript on the first A1 clip (about 4.8 s long): "Hallo zusammen."
/// then a 2.2 s pause, "Ich kann meinen Bildschirm nicht teilen." and "Okay weiter."
fn session() -> Session {
    let mut s = Session::default();
    s.execute("file.openDemoProject", json!({})).unwrap();
    let q = s.active_sequence().unwrap();
    let a = &q.audio_tracks[0].items[0];
    let (item, sin) = (a.item, a.source_in);
    let sec = |x: f64| sin + Tick::from_seconds_f64(x);
    let mut t = Transcript { language: "de".into(), source: "test".into(), ..Default::default() };
    for (text, a, b) in [
        ("Hallo", 0.1, 0.4),
        ("zusammen.", 0.4, 0.8),
        ("Ich", 3.0, 3.1),
        ("kann", 3.1, 3.2),
        ("meinen", 3.2, 3.3),
        ("Bildschirm", 3.3, 3.5),
        ("nicht", 3.5, 3.6),
        ("teilen.", 3.6, 3.8),
        ("Okay", 4.0, 4.2),
        ("weiter.", 4.2, 4.5),
    ] {
        t.words.push(Word::new(text, sec(a), sec(b)));
    }
    t.normalize();
    s.execute("transcript.set", json!({"item": item.0, "transcript": serde_json::to_value(&t).unwrap()})).unwrap();
    s
}

fn list(s: &mut Session) -> Vec<Value> {
    s.execute("cleanup.list", json!({})).unwrap()["suggestions"].as_array().unwrap().clone()
}

#[test]
fn find_pauses_review_and_apply() {
    let mut s = session();
    assert!(s.execute("cleanup.apply", json!({})).is_err(), "nothing accepted yet");
    let r = s.execute("cleanup.findPauses", json!({"minSeconds": 2.0, "keepSeconds": 0.1, "motion": false})).unwrap();
    assert!(r["added"].as_u64().unwrap() >= 1, "{r}");
    let l = list(&mut s);
    let pause = l.iter().find(|x| x["category"] == "pause" && x["seconds"].as_f64().unwrap() > 2.0).unwrap();
    assert_eq!(pause["status"], "pending");
    assert_eq!(pause["source"], "auto");

    // running it again replaces the pending automatic pauses instead of duplicating them
    s.execute("cleanup.findPauses", json!({"minSeconds": 2.0, "keepSeconds": 0.1, "motion": false})).unwrap();
    assert_eq!(list(&mut s).len(), l.len());

    // the agent reads the transcript in pages of numbered chunks
    let r = s.execute("cleanup.transcript", json!({"maxWords": 5, "limit": 1})).unwrap();
    assert_eq!(r["chunks"][0]["from"], 0, "{r}");
    assert_eq!(r["next"], 1, "{r}");
    let all = s.execute("cleanup.transcript", json!({"maxWords": 5, "limit": 100, "offset": 0})).unwrap();
    assert!(all["next"].is_null());
    let joined: Vec<String> = all["chunks"].as_array().unwrap().iter().map(|c| c["text"].as_str().unwrap().to_string()).collect();
    assert!(joined.iter().any(|t| t.contains("Bildschirm")), "{joined:?}");
    let far = s.execute("cleanup.transcript", json!({"offset": u64::MAX})).unwrap();
    assert!(far["chunks"].as_array().unwrap().is_empty());

    // an agent marks the screen sharing trouble by word index
    let r = s
        .execute(
            "cleanup.suggest",
            json!({"suggestions": [
                {"from": 2, "to": 7, "category": "technical", "reason": "Bildschirmfreigabe klappt nicht"},
                {"startSeconds": 1.0, "endSeconds": 0.5, "category": "waiting"},
                {"from": 999},
            ]}),
        )
        .unwrap();
    assert_eq!(r["added"].as_array().unwrap().len(), 1, "{r}");
    assert_eq!(r["errors"].as_array().unwrap().len(), 2, "{r}");
    let tech = list(&mut s).into_iter().find(|x| x["category"] == "technical").unwrap();
    assert_eq!(tech["excerpt"], "Ich kann meinen Bildschirm nicht teilen.");

    // accept all pending pauses and the technical range, then cut
    s.execute("cleanup.setStatus", json!({"status": "accepted", "category": "pause", "from": "pending"})).unwrap();
    s.execute("cleanup.setStatus", json!({"status": "accepted", "ids": [tech["id"]]})).unwrap();
    assert!(s.execute("cleanup.setStatus", json!({"status": "accepted"})).is_err(), "needs ids, a filter or all");
    let before = s.active_sequence().unwrap().duration();
    let r = s.execute("cleanup.apply", json!({})).unwrap();
    let removed = r["removedSeconds"].as_f64().unwrap();
    assert!(removed > 3.5, "{r}");
    let after = s.active_sequence().unwrap().duration();
    assert!(after < before, "the sequence got shorter");
    s.active_sequence().unwrap().check().unwrap();
    let words: Vec<String> =
        s.execute("transcript.inspect", json!({})).unwrap()["words"].as_array().unwrap().iter().map(|w| w["text"].as_str().unwrap().to_string()).collect();
    assert!(!words.contains(&"Bildschirm".to_string()), "{words:?}");
    assert!(words.contains(&"Okay".to_string()), "{words:?}");
    assert!(list(&mut s).iter().all(|x| x["status"] != "accepted"), "accepted suggestions are consumed");

    // one undo restores the cut and the suggestions
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(s.active_sequence().unwrap().duration(), before);
    assert!(list(&mut s).iter().any(|x| x["status"] == "accepted"));
}

#[test]
fn update_reject_remove_and_motion_scan() {
    let mut s = session();
    let r =
        s.execute("cleanup.suggest", json!({"suggestions": [{"startSeconds": 1.0, "endSeconds": 2.0, "category": "waiting", "reason": "warten"}]})).unwrap();
    let id = r["added"][0].as_u64().unwrap();
    let r = s.execute("cleanup.update", json!({"id": id, "endSeconds": 3.0, "reason": "warten auf Anna"})).unwrap();
    assert!(r["endSeconds"].as_f64().unwrap() > 2.9, "{r}");
    assert_eq!(r["reason"], "warten auf Anna");
    assert!(s.execute("cleanup.update", json!({"id": id, "startSeconds": 5.0, "endSeconds": 4.0})).is_err());
    assert!(s.execute("cleanup.update", json!({"id": 12345})).is_err());
    s.execute("cleanup.setStatus", json!({"status": "rejected", "all": true})).unwrap();
    assert!(s.execute("cleanup.apply", json!({})).is_err(), "rejected ranges are not cut");
    s.execute("cleanup.remove", json!({})).unwrap();
    assert!(list(&mut s).is_empty());

    // the picture scan runs on real (demo) video without failing
    let r = s.execute("cleanup.findPauses", json!({"minSeconds": 2.0, "keepSeconds": 0.1, "stepSeconds": 0.5})).unwrap();
    assert!(r["framesSampled"].as_u64().unwrap() > 0, "{r}");
}

#[test]
fn hostile_params_are_errors() {
    let mut s = session();
    for p in [
        json!({}),
        json!({"suggestions": "x"}),
        json!({"suggestions": [{"start": -5, "end": 10}]}),
        json!({"suggestions": [{"startSeconds": f64::MAX, "endSeconds": 1.0}]}),
        json!({"suggestions": [{"startSeconds": 0.0, "endSeconds": 1.0, "category": "bogus"}]}),
        json!({"suggestions": [{"from": u64::MAX, "to": 0}]}),
    ] {
        assert!(s.execute("cleanup.suggest", p.clone()).is_err(), "{p}");
    }
    for p in [json!({"minSeconds": -1}), json!({"minSeconds": 1e300}), json!({"stepSeconds": "x"})] {
        assert!(s.execute("cleanup.findPauses", p.clone()).is_err(), "{p}");
    }
    let r = s.execute("cleanup.findPauses", json!({"minSeconds": 0.0, "stepSeconds": 0.0, "motionLevel": -1.0, "motionArea": 9.0})).unwrap();
    assert!(r["added"].is_u64());
    assert!(s.execute("cleanup.setStatus", json!({"status": "maybe", "all": true})).is_err());
}
