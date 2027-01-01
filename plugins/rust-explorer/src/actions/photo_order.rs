//! Supply the active Explorer folder order without a temporary file or a long command line.
use super::*;
use std::{io::Write, process::{Command, Stdio}};
use winrust_common::photo_order::{FLAG, encode};

/// What Windows answers about the default program of a file's type, None when the type has none (without the flag
/// that is the class "Unknown", with its "How do you want to open this file?").
fn assoc(p: &Path, what: ASSOCSTR) -> Option<String> {
    let ext = w(&format!(".{}", p.extension()?.to_string_lossy()));
    let (mut buf, mut len) = ([0u16; 1024], 1024u32);
    let hr = unsafe { AssocQueryStringW(ASSOCF_INIT_IGNOREUNKNOWN, what, ext.as_ptr(), ptr::null(), buf.as_mut_ptr(), &mut len) };
    let text = String::from_utf16_lossy(&buf[..buf.iter().position(|&c| c == 0)?]);
    (hr == 0 && !text.is_empty()).then_some(text)
}

/// Another program the user has for this type of picture opens it (#5516). PhotoView keeps a type Windows has no
/// program for. The ProgID tells the two apart: a Store app such as Photos has one, but no exe to ask for.
pub(super) fn is_default(p: &Path) -> bool { ours(assoc(p, ASSOCSTR_EXECUTABLE).as_deref(), assoc(p, ASSOCSTR_PROGID).as_deref()) }

fn ours(exe: Option<&str>, prog_id: Option<&str>) -> bool {
    prog_id.is_none() || exe.and_then(|e| Path::new(e).file_name()).is_some_and(|n| n.eq_ignore_ascii_case("photoview.exe"))
}

fn names<'a>(rows: &'a [Row], hidden: &'a [Vec<Row>]) -> impl Iterator<Item = &'a str> {
    rows.iter().flat_map(move |r| {
        // Folded detail groups retain their rows separately. Put them back at their heading.
        if r.hdr { hidden.get(r.grp as usize).map_or(&[][..], Vec::as_slice) }
        else { std::slice::from_ref(r) }
    }).filter(|r| !r.hdr && !r.dir && is_pic(Path::new(&r.name))).map(|r| r.name.as_str())
}

fn snapshot(p: &Path) -> Option<Vec<u8>> {
    // Desktop, search, archive and namespace launches keep their previous behavior.
    if desk() || ui::searching() { return None; }
    ST.with_borrow(|st| {
        if p.parent() != Some(st.dir.as_path()) || no_folder(&st.dir)
            || zipx::split_zip(&st.dir).is_some() || sh::is_portable(&st.dir) { return None; }
        let selected = p.file_name()?.to_str()?;
        if !names(&st.rows, &st.hidden).any(|name| name == selected) { return None; }
        encode(names(&st.rows, &st.hidden))
    })
}

pub(super) fn launch(exe: &Path, p: &Path) {
    let mut cmd = Command::new(exe);
    cmd.arg(p);
    if let Some(data) = snapshot(p) {
        // Old PhotoView builds ignore the extra argument; a closed pipe is harmless.
        if let Ok(mut child) = cmd.arg(FLAG).stdin(Stdio::piped()).spawn()
            && let Some(mut input) = child.stdin.take()
        {
            // A large album must not block the Explorer UI.
            let _ = std::thread::Builder::new().spawn(move || { let _ = input.write_all(&data); });
        }
    } else {
        let _ = cmd.spawn();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_goes_to_photoview_only_while_windows_has_no_other_program_for_it() {
        let pv = Some(r"C:\Program Files\photoview\PhotoView.exe");
        assert!(ours(pv, Some("WinRustPhoto")));
        assert!(ours(pv, Some(r"Applications\photoview.exe"))); // picked with "Choose another app"
        assert!(!ours(Some(r"C:\Program Files\qimgv\qimgv.exe"), Some("qimgv.png")));
        assert!(!ours(None, Some("AppX43hnxtbyyps62jhe9sqpdzxn1790zetc"))); // Photos: a Store app
        assert!(ours(None, None)); // no program at all: not Windows' "How do you want to open this file?"
    }

    #[test]
    fn windows_tells_a_type_with_a_program_from_one_without() {
        assert!(assoc(Path::new("a.txt"), ASSOCSTR_PROGID).is_some());
        assert!(!is_default(Path::new("a.txt")));
        assert!(is_default(Path::new("a.winrust-no-such-type")));
    }

    #[test]
    #[ignore]
    fn live_registered_type() {
        for e in ["wrpic", "winrust-no-such-type", "txt", "png", "jpg", "webp", "heic", "avif", "bmp"] { let q = format!("x.{e}"); let q = Path::new(&q); println!("{e}: exe={:?} progid={:?} -> photoview {}", assoc(q, ASSOCSTR_EXECUTABLE), assoc(q, ASSOCSTR_PROGID), is_default(q)); }
        assert_eq!(is_default(Path::new("x.wrpic")).to_string(), std::env::var("WANT").unwrap());
    }

    #[test]
    fn current_order_includes_folded_groups_skips_headers_folders_and_non_pictures() {
        let row = |name: &str, dir, hdr, grp| Row { name: name.into(), dir, hdr, grp, size: 0, time: 0, display_date: None, avail: 0, created: 0, duration: None, icon: -1, thumb: -2 };
        let rows = [row("Later", false, true, 0), row("10.jpg", false, false, 0),
            row("two.png", true, false, 0), row("Folded", false, true, 1),
            row("Older", false, true, 2), row("1.jpg", false, false, 2),
            row("notes.txt", false, false, 2)];
        let hidden = vec![vec![], vec![row("\u{4e2d}.png", false, false, 1)], vec![]];
        assert_eq!(names(&rows, &hidden).collect::<Vec<_>>(), ["10.jpg", "\u{4e2d}.png", "1.jpg"]);
    }
}
