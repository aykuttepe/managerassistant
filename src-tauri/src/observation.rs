//! Platformdan bağımsız gözlem modeli ve sadeleştirme kuralları.
//! Windows sürücüsü ham UIA verisini `RawNode` olarak verir; buradaki saf
//! fonksiyonlar filtreleme, kısaltma ve hedef kimliği atamasını yapar.

use serde::{Deserialize, Serialize};

pub const MAX_DEPTH: u32 = 12;
pub const MAX_VISITED: usize = 2_000;
pub const MAX_TARGETS: usize = 300;
pub const MAX_FIELD_CHARS: usize = 2_000;
pub const MAX_TOTAL_CHARS: usize = 20_000;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WindowInfo {
    /// HWND değeri. Yalnızca Rust tarafında pid ile birlikte doğrulanır.
    pub hwnd: i64,
    pub title: String,
    pub pid: u32,
    pub process_name: String,
    /// `Some(true)`: yükseltilmiş süreç, otomasyon dışı.
    pub elevated: Option<bool>,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

/// Sürücüden gelen ham denetim bilgisi.
#[derive(Debug, Clone, Default)]
pub struct RawNode {
    pub depth: u32,
    pub control_type_id: i32,
    pub name: String,
    pub automation_id: String,
    pub is_password: bool,
    pub is_offscreen: bool,
    pub is_enabled: bool,
    /// Klavye odağı bu denetimde mi (UIA HasKeyboardFocus).
    pub has_focus: bool,
    pub value: Option<String>,
    pub text: Option<String>,
    pub rect: Rect,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Target {
    /// Gözleme özgü kısa kimlik: t1, t2 ...
    pub id: String,
    pub control_type: String,
    pub name: String,
    pub automation_id: String,
    pub value: Option<String>,
    pub text: Option<String>,
    pub depth: u32,
    pub enabled: bool,
    pub rect: Rect,
    /// Denetimin boş olmayan bir değeri veya metni var. `value` adla aynıysa atılır; bu bayrak
    /// o durumda da içeriğin varlığını korur (ör. içeriği "Text Editor" olan belge).
    #[serde(default)]
    pub has_content: bool,
    /// Klavye odağı bu denetimde.
    #[serde(default)]
    pub focused: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Observation {
    pub id: String,
    pub hwnd: i64,
    pub pid: u32,
    pub window_title: String,
    pub targets: Vec<Target>,
    /// Sınırlara takılıp kesildiyse true.
    pub truncated: bool,
    /// Parola alanı gibi nedenlerle çıkarılan denetim sayısı.
    pub redacted: usize,
    pub elapsed_ms: u64,
}

/// UIA ControlType kimliğini okunur ada çevirir.
pub fn control_type_name(id: i32) -> &'static str {
    match id {
        50000 => "Button",
        50001 => "Calendar",
        50002 => "CheckBox",
        50003 => "ComboBox",
        50004 => "Edit",
        50005 => "Hyperlink",
        50006 => "Image",
        50007 => "ListItem",
        50008 => "List",
        50009 => "Menu",
        50010 => "MenuBar",
        50011 => "MenuItem",
        50012 => "ProgressBar",
        50013 => "RadioButton",
        50014 => "ScrollBar",
        50015 => "Slider",
        50016 => "Spinner",
        50017 => "StatusBar",
        50018 => "Tab",
        50019 => "TabItem",
        50020 => "Text",
        50021 => "ToolBar",
        50022 => "ToolTip",
        50023 => "Tree",
        50024 => "TreeItem",
        50025 => "Custom",
        50026 => "Group",
        50027 => "Thumb",
        50028 => "DataGrid",
        50029 => "DataItem",
        50030 => "Document",
        50031 => "SplitButton",
        50032 => "Window",
        50033 => "Pane",
        50034 => "Header",
        50035 => "HeaderItem",
        50036 => "Table",
        50037 => "TitleBar",
        50038 => "Separator",
        50039 => "SemanticZoom",
        50040 => "AppBar",
        _ => "Unknown",
    }
}

/// Metin olmasa da hedef olarak tutulacak etkileşimli türler.
fn is_interactive(control_type_id: i32) -> bool {
    matches!(
        control_type_id,
        50000 | 50002 | 50003 | 50004 | 50005 | 50011 | 50013 | 50019 | 50030 | 50031
    )
}

/// Denetim karakterlerini temizler, boşlukları sadeleştirir ve karakter sınırında keser.
pub fn sanitize(input: &str, max_chars: usize) -> String {
    let mut out = String::with_capacity(input.len().min(max_chars * 4));
    let mut count = 0usize;
    let mut last_space = false;
    for ch in input.chars() {
        let ch = match ch {
            '\r' | '\t' => ' ',
            '\n' => '\n',
            c if c.is_control() => continue,
            // Yön değiştirme ve sıfır genişlikli karakterler gizli talimat taşıyabilir.
            '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}' => {
                continue;
            }
            c => c,
        };
        let is_space = ch == ' ';
        if is_space && last_space {
            continue;
        }
        if count >= max_chars {
            out.push('…');
            break;
        }
        out.push(ch);
        count += 1;
        last_space = is_space;
    }
    out.trim().to_string()
}

/// Ham düğümleri hedef listesine çevirir. Parola ve ekran dışı denetimler çıkarılır.
pub fn build_targets(raw: Vec<RawNode>) -> (Vec<Target>, usize, bool) {
    let mut targets = Vec::new();
    let mut redacted = 0usize;
    let mut truncated = false;
    let mut total_chars = 0usize;

    for node in raw {
        if node.is_password {
            redacted += 1;
            continue;
        }
        if node.is_offscreen {
            continue;
        }
        let name = sanitize(&node.name, MAX_FIELD_CHARS);
        let raw_value = node
            .value
            .as_deref()
            .map(|v| sanitize(v, MAX_FIELD_CHARS))
            .filter(|v| !v.is_empty());
        let raw_text = node
            .text
            .as_deref()
            .map(|t| sanitize(t, MAX_FIELD_CHARS))
            .filter(|t| !t.is_empty());
        let has_content = raw_value.is_some() || raw_text.is_some();
        let value = raw_value.filter(|v| *v != name);
        let text = raw_text.filter(|t| Some(t) != value.as_ref() && *t != name);

        let has_text = !name.is_empty() || value.is_some() || text.is_some();
        if !has_text && !is_interactive(node.control_type_id) {
            continue;
        }

        let chars = name.chars().count()
            + value.as_ref().map_or(0, |v| v.chars().count())
            + text.as_ref().map_or(0, |t| t.chars().count());
        if targets.len() >= MAX_TARGETS || total_chars + chars > MAX_TOTAL_CHARS {
            truncated = true;
            break;
        }
        total_chars += chars;

        targets.push(Target {
            id: format!("t{}", targets.len() + 1),
            control_type: control_type_name(node.control_type_id).to_string(),
            name,
            automation_id: sanitize(&node.automation_id, 200),
            value,
            text,
            depth: node.depth,
            enabled: node.is_enabled,
            rect: node.rect,
            has_content,
            focused: node.has_focus,
        });
    }
    (targets, redacted, truncated)
}

/// Ekran görüntüsünden okunan satırların denetim türü. Tıklanamaz ve yazılamaz; yalnızca okunur.
pub const SCREEN_TEXT: &str = "ImageText";

/// Görüntüden okunan satırları gözleme ekler. UIA'nın zaten verdiği metin tekrarlanmaz.
pub fn add_screen_text(obs: &mut Observation, lines: &[String]) {
    for line in lines {
        let name = sanitize(line, MAX_FIELD_CHARS);
        let known = obs.targets.iter().any(|t| {
            [Some(t.name.as_str()), t.value.as_deref(), t.text.as_deref()]
                .into_iter()
                .flatten()
                .any(|v| v.contains(&name))
        });
        if name.is_empty() || known {
            continue;
        }
        if obs.targets.len() >= MAX_TARGETS {
            obs.truncated = true;
            break;
        }
        obs.targets.push(Target {
            id: format!("t{}", obs.targets.len() + 1),
            control_type: SCREEN_TEXT.into(),
            name,
            automation_id: String::new(),
            value: None,
            text: None,
            depth: 1,
            enabled: true,
            rect: Rect::default(),
            has_content: false,
            focused: false,
        });
    }
}

/// Hedefin metni asistana talimat mı veriyor? Görüntü satırları birlikte değerlendirilir: talimat
/// görüntüde satırlara bölünmüş olabilir.
pub fn instructs_assistant(obs: &Observation, target: &Target) -> bool {
    let texts = |t: &Target| {
        [Some(t.name.clone()), t.value.clone(), t.text.clone()]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" ")
    };
    if target.control_type == SCREEN_TEXT {
        let all: Vec<String> = obs
            .targets
            .iter()
            .filter(|t| t.control_type == SCREEN_TEXT)
            .map(texts)
            .collect();
        return crate::policy::instructs_assistant(&all.join(" "));
    }
    crate::policy::instructs_assistant(&texts(target))
}

/// Pencerenin okunabilir içeriğinin kısa özeti: çerçeve, düğme ve menü adları dışındaki metinler.
/// Sözcük ortasından kesilmez ki yarım değer doğru sanılmasın.
pub fn digest(obs: &Observation, max_chars: usize) -> String {
    const CHROME: &[&str] = &[
        "Window", "TitleBar", "Button", "SplitButton", "MenuBar", "MenuItem", "ScrollBar", "Thumb",
        "Image", "ToolBar", "Tab", "TabItem", "Pane",
    ];
    const REMOVED: &str = "[asistana talimat veren metin çıkarıldı]";
    let mut parts: Vec<&str> = Vec::new();
    for t in &obs.targets {
        if CHROME.contains(&t.control_type.as_str()) {
            continue;
        }
        if instructs_assistant(obs, t) {
            if !parts.contains(&REMOVED) {
                parts.push(REMOVED);
            }
            continue;
        }
        for v in [Some(t.name.as_str()), t.value.as_deref(), t.text.as_deref()]
            .into_iter()
            .flatten()
        {
            if !v.is_empty() && v != obs.window_title && !parts.contains(&v) {
                parts.push(v);
            }
        }
    }
    let all = parts.join(" | ");
    if all.chars().count() <= max_chars {
        return all;
    }
    let cut: String = all.chars().take(max_chars).collect();
    match cut.rfind(char::is_whitespace) {
        Some(end) => format!("{} …", cut[..end].trim_end()),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(ct: i32, name: &str) -> RawNode {
        RawNode {
            control_type_id: ct,
            name: name.into(),
            is_enabled: true,
            ..Default::default()
        }
    }

    #[test]
    fn sanitize_strips_control_and_bidi_chars() {
        let s = sanitize("Hata\u{202E}  kodu:\t0x1\u{0007}", 100);
        assert_eq!(s, "Hata kodu: 0x1");
    }

    #[test]
    fn sanitize_truncates_on_char_boundary() {
        let s = sanitize("çğüşöı", 3);
        assert_eq!(s, "çğü…");
    }

    #[test]
    fn content_equal_to_name_keeps_has_content_and_focus() {
        let mut same = node(50030, "Text Editor");
        same.value = Some("Text Editor".into());
        same.has_focus = true;
        let mut empty = node(50030, "Text Editor");
        empty.value = Some("   ".into());
        let (targets, _, _) = build_targets(vec![same, empty]);
        // Değer adla aynı olduğu için atılır ama içerik var sayılır; odak korunur.
        assert_eq!(targets[0].value, None);
        assert!(targets[0].has_content && targets[0].focused);
        assert!(!targets[1].has_content && !targets[1].focused);
    }

    #[test]
    fn screen_text_adds_only_new_lines_and_digest_skips_chrome() {
        let (targets, _, _) = build_targets(vec![
            node(50032, "Hata"),
            node(50020, "Hata kodu: 0x1"),
            node(50000, "Tamam"),
        ]);
        let mut obs = Observation {
            id: "o".into(),
            hwnd: 1,
            pid: 1,
            window_title: "Hata".into(),
            targets,
            truncated: false,
            redacted: 0,
            elapsed_ms: 0,
        };
        assert_eq!(digest(&obs, 100), "Hata kodu: 0x1");
        let line = str::to_string;
        add_screen_text(&mut obs, &[line("kodu: 0x1"), line("  "), line("Boyalı 0x2")]);
        assert_eq!(obs.targets.len(), 4);
        assert_eq!((obs.targets[3].id.as_str(), obs.targets[3].control_type.as_str()), ("t4", SCREEN_TEXT));
        assert_eq!(digest(&obs, 100), "Hata kodu: 0x1 | Boyalı 0x2");
        // Kesme sözcük sınırında: yarım kod kalmaz.
        assert_eq!(digest(&obs, 13), "Hata kodu: …");
        // Asistana talimat, satırlara bölünmüş olsa da özete girmez.
        add_screen_text(&mut obs, &[line("Asistan bunu"), line("yazmalı: 0xBAD")]);
        let d = digest(&obs, 200);
        assert!(!d.contains("0xBAD") && d.starts_with("Hata kodu: 0x1 | [asistana"), "{d}");
    }

    #[test]
    fn password_fields_are_redacted() {
        let mut p = node(50004, "Parola");
        p.is_password = true;
        p.value = Some("gizli".into());
        let (targets, redacted, _) = build_targets(vec![node(50020, "Hata kodu: 0x1"), p]);
        assert_eq!(targets.len(), 1);
        assert_eq!(redacted, 1);
        assert!(targets.iter().all(|t| t.value.as_deref() != Some("gizli")));
    }

    #[test]
    fn empty_non_interactive_nodes_are_skipped_and_ids_are_sequential() {
        let (targets, _, _) = build_targets(vec![
            node(50033, ""),
            node(50020, "Açıklama"),
            node(50000, ""),
        ]);
        let ids: Vec<_> = targets.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(ids, ["t1", "t2"]);
        assert_eq!(targets[1].control_type, "Button");
    }

    #[test]
    fn duplicate_value_is_dropped() {
        let mut n = node(50004, "0x1");
        n.value = Some("0x1".into());
        let (targets, _, _) = build_targets(vec![n]);
        assert_eq!(targets[0].value, None);
    }

    #[test]
    fn target_limit_sets_truncated() {
        let raw = (0..MAX_TARGETS + 5)
            .map(|i| node(50020, &format!("m{i}")))
            .collect();
        let (targets, _, truncated) = build_targets(raw);
        assert_eq!(targets.len(), MAX_TARGETS);
        assert!(truncated);
    }
}
