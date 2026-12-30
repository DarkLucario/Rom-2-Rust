//! What the test found, as one page with pictures.
use std::path::{Path, PathBuf};

use serde_json::json;

use crate::common::{Res, write_text};
use crate::start_page::escape;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum State { Passed, Failed, NotTested }
impl State { fn word(self) -> &'static str { match self { State::Passed => "passed", State::Failed => "FAILED", State::NotTested => "not tested" } } }

pub struct Shot { pub frame: u32, pub app: Option<String>, pub pc: Option<String>, pub original: Option<String>, pub difference: Option<String>, pub count: Option<usize> }

pub struct Report { title: String, about: String, checks: Vec<(String, State, String)>, notes: Vec<String>, pub speed: Option<(f64, f64)>, pub shots: Vec<Shot>, pub screens: Vec<(String, String)> }

impl Report {
    pub fn new(title: String, about: String) -> Self { Report { title, about, checks: vec![], notes: vec![], speed: None, shots: vec![], screens: vec![] } }
    pub fn add(&mut self, name: impl Into<String>, state: State, text: impl Into<String>) { self.checks.push((name.into(), state, text.into().trim().to_owned())) }
    pub fn note(&mut self, text: impl Into<String>) { self.notes.push(text.into()) }

    /// One failure is a failure. Something that was not tested is not a pass.
    pub fn state(&self) -> State {
        let any = |s| self.checks.iter().any(|c| c.1 == s);
        if any(State::Failed) { State::Failed } else if any(State::NotTested) || self.checks.is_empty() { State::NotTested } else { State::Passed }
    }
    /// The program's exit code: 0 passed, 1 failed, 2 nothing failed but not everything was tested.
    pub fn code(&self) -> u32 { match self.state() { State::Passed => 0, State::Failed => 1, State::NotTested => 2 } }
    fn verdict(&self) -> &'static str { match self.state() { State::Passed => "PASSED", State::Failed => "FAILED", State::NotTested => "INCOMPLETE: nothing failed, but not everything was tested" } }
    fn pace(&self) -> Option<String> { self.speed.map(|(mean, slow)| format!("The game could make {mean:.0} pictures a second in this emulator, and {slow:.0} in its slowest 60 frames.")) }

    pub fn text(&self) -> String {
        let mut out = format!("{}\n", self.verdict());
        for (name, state, text) in &self.checks { out += &format!("  {:<10}  {name}: {}\n", state.word(), text.replace('\n', "\n              ")) }
        for n in self.pace().iter().chain(&self.notes) { out += &format!("  {n}\n") }
        out.trim_end().to_owned()
    }

    pub fn write(&self, folder: &Path) -> Res<PathBuf> {
        let picture = |p: &Option<String>| p.as_ref().map_or("<td>–</td>".into(), |p| format!("<td><img src=\"{}\" loading=lazy></td>", escape(p)));
        let mut page = format!("<!doctype html><meta charset=utf-8><title>{0}</title><style>body{{font:16px/1.5 system-ui,sans-serif;max-width:1500px;margin:24px auto;padding:0 20px;background:#fff;color:#1c1f24}}table{{border-collapse:collapse;width:100%}}td,th{{text-align:left;vertical-align:top;padding:6px 10px;border-top:1px solid #d5d9df}}img{{max-width:100%;image-rendering:pixelated}}.p{{color:#176b35}}.F{{color:#b3261e;font-weight:700}}.n{{color:#7a5a00}}.w{{white-space:pre-wrap;overflow-wrap:anywhere}}</style><h1>{0}</h1><p>{1}</p><h2 class={2}>{3}</h2><table>",
            escape(&self.title), escape(&self.about), &self.state().word()[..1], self.verdict());
        for (name, state, text) in &self.checks { page += &format!("<tr><td>{}<td class={}>{}<td class=w>{}", escape(name), &state.word()[..1], state.word(), escape(text)) }
        page += "</table>";
        for n in self.pace().iter().chain(&self.notes) { page += &format!("<p class=w>{}</p>", escape(n)) }
        page += "<h2>Chosen frames</h2><p>The app may show more at the sides than the others. Only the middle is compared, so look at the sides yourself. In the last column white pixels differ between app and PC.</p><table><tr><th>Frame<th>App<th>PC<th>Original<th>Different pixels";
        for s in &self.shots {
            let count = match s.count { None => "<td>not compared</td>".into(), Some(0) => "<td>0</td>".into(), Some(n) => format!("<td class=F>{n}<br><img src=\"{}\"></td>", escape(s.difference.as_deref().unwrap_or(""))) };
            page += &format!("<tr><td>{}{}{}{}{count}", s.frame, picture(&s.app), picture(&s.pc), picture(&s.original));
        }
        page += "</table><h2>The whole screen</h2>";
        for (what, file) in &self.screens { page += &format!("<p>{}<br><img src=\"{}\" loading=lazy></p>", escape(what), escape(file)) }
        page += "<p>Private: this page shows pictures of the game.</p>";
        let all = json!({"state": self.state().word(), "about": self.about, "checks": self.checks.iter().map(|(n, s, t)| json!({"name": n, "state": s.word(), "text": t})).collect::<Vec<_>>(), "speed": self.speed.map(|s| json!({"mean": s.0, "slowest_60": s.1})), "notes": self.notes});
        write_text(&folder.join("result.json"), &serde_json::to_string_pretty(&all).unwrap())?;
        let file = folder.join("report.html");
        write_text(&file, &page)?;
        Ok(file)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failure_or_a_gap_is_never_a_pass() {
        let mut r = Report::new("<x>".into(), String::new());
        assert_eq!(r.code(), 2);
        r.add("a", State::Passed, "fine");
        assert_eq!(r.code(), 0);
        r.add("b", State::NotTested, "no save");
        assert_eq!(r.code(), 2);
        r.add("c", State::Failed, "1 pixel <b>");
        r.shots.push(Shot { frame: 7, app: Some("a.png".into()), pc: None, original: None, difference: Some("d.png".into()), count: Some(1) });
        assert_eq!(r.code(), 1);
        let t = tempfile::tempdir().unwrap();
        let page = std::fs::read_to_string(r.write(t.path()).unwrap()).unwrap();
        assert!(page.contains("FAILED") && page.contains("&lt;x&gt;") && page.contains("1 pixel &lt;b&gt;") && page.contains("d.png"));
        assert!(std::fs::read_to_string(t.path().join("result.json")).unwrap().contains("not tested") && r.text().starts_with("FAILED"));
    }
}
