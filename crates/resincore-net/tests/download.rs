//! Download file names and writing (phase-3 design §11.5). Files are written only in a
//! temporary directory, never in the user's Downloads.

use resincore_net::download::{
    DownloadFile, FALLBACK_NAME, MAX_FILENAME_BYTES, is_executable, part_path, sanitize_filename,
    suggested_filename, zone_identifier,
};
use resincore_url::Url;

#[test]
fn sanitize_removes_paths_and_forbidden_characters() {
    assert_eq!(sanitize_filename("report.pdf"), "report.pdf");
    assert_eq!(sanitize_filename("../../etc/passwd"), "_.._etc_passwd");
    assert_eq!(
        sanitize_filename("..\\..\\Windows\\win.ini"),
        "_.._Windows_win.ini"
    );
    assert_eq!(sanitize_filename("C:\\boot.ini"), "C__boot.ini");
    assert_eq!(
        sanitize_filename("a<b>c:d\"e|f?g*h.txt"),
        "a_b_c_d_e_f_g_h.txt"
    );
    assert_eq!(
        sanitize_filename("tab\there\nnewline.txt"),
        "tab_here_newline.txt"
    );
    assert_eq!(sanitize_filename("nul\0byte"), "nul_byte");
    // Hidden files and trailing dots/spaces.
    assert_eq!(sanitize_filename(".bashrc"), "bashrc");
    assert_eq!(sanitize_filename("name. . "), "name");
    assert_eq!(sanitize_filename("   spaced.txt  "), "spaced.txt");
    // Empty results fall back.
    for empty in ["", "   ", "...", "/", "\\\\", "?*"] {
        assert_eq!(sanitize_filename(empty), FALLBACK_NAME, "{empty:?}");
    }
    // Unicode stays.
    assert_eq!(sanitize_filename("รายงาน ประจำปี.pdf"), "รายงาน ประจำปี.pdf");
}

#[test]
fn bidi_controls_cannot_disguise_the_extension() {
    // "invoice\u{202E}fdp.exe" displays as "invoiceexe.pdf".
    let s = sanitize_filename("invoice\u{202E}fdp.exe");
    assert_eq!(s, "invoice_fdp.exe");
    assert!(is_executable(&s));
}

#[test]
fn windows_device_names() {
    for name in [
        "CON",
        "con.txt",
        "Prn.pdf",
        "AUX",
        "nul.tar.gz",
        "COM1",
        "lpt9.log",
        "COM\u{b9}",
        "conin$",
    ] {
        let s = sanitize_filename(name);
        assert!(s.starts_with('_'), "{name} -> {s}");
    }
    for fine in ["console.txt", "com10", "lpt", "auxiliary.doc"] {
        assert_eq!(sanitize_filename(fine), fine);
    }
}

#[test]
fn length_is_capped_and_extension_kept() {
    let long = format!("{}.tar.gz", "a".repeat(300));
    let s = sanitize_filename(&long);
    assert!(s.len() <= MAX_FILENAME_BYTES);
    assert!(s.ends_with(".gz"));
    // Multi-byte characters are never cut in half.
    let thai = format!("{}.txt", "ก".repeat(100)); // 300 bytes
    let s = sanitize_filename(&thai);
    assert!(s.len() <= MAX_FILENAME_BYTES);
    assert!(s.ends_with(".txt"));
    assert!(s.trim_end_matches(".txt").chars().all(|c| c == 'ก'));
}

#[test]
fn suggested_names() {
    let u = |s: &str| Url::parse(s).unwrap();
    assert_eq!(
        suggested_filename(
            Some("attachment; filename=\"q3.pdf\""),
            &u("https://a.test/dl?id=1"),
            None
        ),
        "q3.pdf"
    );
    assert_eq!(
        suggested_filename(
            Some(
                "attachment; filename*=UTF-8''%E0%B8%A3%E0%B8%B2%E0%B8%A2%E0%B8%87%E0%B8%B2%E0%B8%99.txt"
            ),
            &u("https://a.test/x"),
            None
        ),
        "รายงาน.txt"
    );
    // A path in the header keeps only its last part.
    assert_eq!(
        suggested_filename(
            Some("attachment; filename=\"../../evil.sh\""),
            &u("https://a.test/"),
            None
        ),
        "evil.sh"
    );
    assert_eq!(
        suggested_filename(None, &u("https://a.test/files/My%20File.zip"), None),
        "My File.zip"
    );
    assert_eq!(
        suggested_filename(None, &u("https://a.test/"), Some("text/html")),
        "a.test.html"
    );
    assert_eq!(
        suggested_filename(None, &u("https://a.test/data"), Some("application/json")),
        "data.json"
    );
    assert_eq!(
        suggested_filename(
            Some("attachment; filename=\"CON\""),
            &u("https://a.test/"),
            Some("text/plain")
        ),
        "_CON.txt"
    );
}

#[test]
fn executables() {
    for e in [
        "setup.exe",
        "a.MSI",
        "run.bat",
        "x.ps1",
        "inst.sh",
        "app.dmg",
        "evil.js",
        "s.scr",
    ] {
        assert!(is_executable(e), "{e}");
    }
    for e in ["photo.jpg", "doc.pdf", "exe", "archive.zip"] {
        assert!(!is_executable(e), "{e}");
    }
}

#[test]
fn writes_through_part_file_and_renames() {
    let dir = std::env::temp_dir().join(format!("resincore-download-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let source = Url::parse("https://user:pw@a.test/f.bin?x=1#frag").unwrap();

    let mut d = DownloadFile::create(&dir, "f.bin").unwrap();
    let final_path = d.final_path().to_owned();
    d.write(b"hello ").unwrap();
    d.write(b"world").unwrap();
    assert!(part_path(&final_path).exists());
    assert!(!final_path.exists());
    assert_eq!(d.written(), 11);
    let done = d.finish(&source).unwrap();
    assert_eq!(done, final_path);
    assert_eq!(std::fs::read(&done).unwrap(), b"hello world");
    assert!(!part_path(&done).exists());

    // Mark-of-the-Web on Windows: the ADS holds zone 3 and no credentials.
    let zone = zone_identifier(&source);
    assert_eq!(
        zone,
        "[ZoneTransfer]\r\nZoneId=3\r\nHostUrl=https://a.test/f.bin?x=1\r\n"
    );
    #[cfg(windows)]
    {
        let mut ads = done.as_os_str().to_owned();
        ads.push(":Zone.Identifier");
        // FAT temp volumes have no streams; NTFS (the normal case) does.
        if let Ok(read) = std::fs::read_to_string(std::path::PathBuf::from(ads)) {
            assert_eq!(read, zone);
        }
    }

    // A second download with the same name gets a numbered one.
    let d2 = DownloadFile::create(&dir, "f.bin").unwrap();
    assert!(d2.final_path().ends_with("f (1).bin"));
    d2.cancel();
    assert!(!part_path(&dir.join("f (1).bin")).exists());

    // Names are sanitized again.
    let d3 = DownloadFile::create(&dir, "../escape.txt").unwrap();
    assert_eq!(d3.final_path().parent(), Some(dir.as_path()));
    d3.cancel();
    let _ = std::fs::remove_dir_all(&dir);
}
