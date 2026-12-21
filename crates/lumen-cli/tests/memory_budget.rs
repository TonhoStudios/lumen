//! Memory budgets: `lumen-cli render` loads fixed, heavy local pages and its peak memory must
//! stay inside a budget (AGENTS.md rule 12).
//!
//! The pages are generated here, the same on every run, and loaded over `file://` through the
//! whole pipeline (scripts, styles, images, timers), without network access. Each page stresses
//! what once took far more memory than it needed: photos below the viewport, large scripts,
//! thousands of custom properties. A budget is the peak measured when it was set plus room for
//! platform and allocator differences; a change that keeps whole subsystems in memory again
//! goes well past it.

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const MIB: u64 = 1024 * 1024;

/// A fresh, empty directory for one test.
fn scratch_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("lumen-memory-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 == 1 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

fn png_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&u32::try_from(data.len()).unwrap().to_be_bytes());
    let mut tagged = kind.to_vec();
    tagged.extend_from_slice(data);
    out.extend_from_slice(&tagged);
    out.extend_from_slice(&crc32(&tagged).to_be_bytes());
}

/// A `width` x `height` RGB PNG of horizontal bands tinted by `seed`: large once decoded,
/// small on disk.
fn banded_png(width: u32, height: u32, seed: u8) -> Vec<u8> {
    let mut raw = Vec::with_capacity((width as usize * 3 + 1) * height as usize);
    for y in 0..height {
        raw.push(0); // filter: none
        let band = ((y / 40) as u8).wrapping_mul(37).wrapping_add(seed);
        for x in 0..width {
            let shade = if (x / 64) % 2 == 0 { band } else { band / 2 };
            raw.extend_from_slice(&[shade, seed, 255 - shade]);
        }
    }
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]); // 8-bit RGB
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    png_chunk(&mut png, b"IHDR", &ihdr);
    png_chunk(
        &mut png,
        b"IDAT",
        &lumen_compress::deflate::compress_zlib_fixed_huffman(&raw),
    );
    png_chunk(&mut png, b"IEND", &[]);
    png
}

/// What one render reported: its peak memory in bytes and the number of DOM nodes it built.
struct Render {
    peak: u64,
    nodes: u64,
}

/// Renders `page` with `lumen-cli` and returns what it reported.
fn render(dir: &Path, page: &Path) -> Render {
    let url = format!("file:///{}", page.display().to_string().replace('\\', "/"));
    let url = url.replace("file:////", "file:///");
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .args(["render", &url])
        .arg(dir.join("out.png"))
        .args(["--width", "800", "--height", "600", "--settle", "100"])
        .arg("--report-memory")
        .env("LUMEN_LOG_DIR", dir.join("logs"))
        .output()
        .expect("run lumen-cli");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "lumen-cli failed: {stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(dir.join("out.png").exists(), "no PNG written: {stdout}");
    let peak = stdout
        .lines()
        .find_map(|line| line.strip_prefix("Peak memory: "))
        .and_then(|rest| rest.strip_suffix(" bytes"))
        .and_then(|bytes| bytes.parse().ok())
        .unwrap_or_else(|| panic!("no peak memory reported: {stdout}"));
    let nodes = stdout
        .split(", ")
        .find_map(|part| part.strip_suffix(" nodes"))
        .and_then(|count| count.parse().ok())
        .unwrap_or_else(|| panic!("no node count reported: {stdout}"));
    Render { peak, nodes }
}

/// Twenty photos of 1600 x 1200 (7.3 MiB each once decoded, about 150 MiB together), stacked
/// so that only the first one reaches the viewport.
fn photo_page(dir: &Path) -> PathBuf {
    let mut html = String::from("<!doctype html><title>photos</title><body style=margin:0>");
    for index in 0..20u8 {
        let name = format!("photo{index}.png");
        fs::write(
            dir.join(&name),
            banded_png(1600, 1200, index.wrapping_mul(11)),
        )
        .unwrap();
        let _ = write!(
            html,
            "<img src={name} style='display:block;width:400px;height:300px'><p>Photo {index}</p>"
        );
    }
    let page = dir.join("photos.html");
    fs::write(&page, html).unwrap();
    page
}

/// A script of about 1.5 MB (3,000 functions with object literals) that builds a long-lived
/// structure and drops many short-lived objects, plus 1,500 custom properties used by 3,000
/// elements.
fn app_page(dir: &Path) -> PathBuf {
    let mut script = String::new();
    for index in 0..3000 {
        let _ = writeln!(
            script,
            "function component{index}(props) {{ var state = {{ id: {index}, label: 'item ' + props.n, \
             tags: [props.n, {index}, 'x{index}'], nested: {{ depth: 1, value: props.n * {index} }} }}; \
             if (state.nested.value > 1e9) {{ return null; }} \
             return {{ render: function () {{ return state.label + ':' + state.tags.length; }}, state: state }}; }}"
        );
    }
    script.push_str(
        "var kept = []; for (var i = 0; i < 3000; i++) { kept.push(window['component' + i]({ n: i })); } \
         var churn = 0; for (var j = 0; j < 40000; j++) { var t = { a: j, b: 'v' + j, c: [j, j + 1] }; churn += t.c.length; } \
         var root = document.getElementById('app'); \
         for (var k = 0; k < 3000; k++) { var el = document.createElement('div'); el.className = 'c' + (k % 50); \
           el.textContent = kept[k].render(); root.appendChild(el); }",
    );
    fs::write(dir.join("app.js"), script).unwrap();
    let mut css = String::from(":root {");
    for index in 0..1500 {
        let _ = write!(css, "--token-{index}: {}px;", index % 37);
    }
    css.push('}');
    for index in 0..50 {
        let _ = write!(
            css,
            ".c{index} {{ padding: var(--token-{}); margin: var(--token-{}); }}",
            index * 7,
            index * 13
        );
    }
    fs::write(dir.join("app.css"), css).unwrap();
    let page = dir.join("app.html");
    fs::write(
        &page,
        "<!doctype html><title>app</title><link rel=stylesheet href=app.css>\
         <div id=app></div><script src=app.js></script>",
    )
    .unwrap();
    page
}

fn assert_within(name: &str, peak: u64, budget_mib: u64) {
    println!("{name}: peak {} MiB (budget {budget_mib} MiB)", peak / MIB);
    assert!(
        peak <= budget_mib * MIB,
        "{name} used {} MiB at peak, over its {budget_mib} MiB budget: something keeps more \
         memory than it needs (AGENTS.md rule 12)",
        peak / MIB
    );
}

#[test]
fn photos_below_the_viewport_stay_within_their_memory_budget() {
    let dir = scratch_dir("photos");
    let report = render(&dir, &photo_page(&dir));
    assert!(report.nodes >= 40, "the photos were not parsed");
    // Measured at 64 MiB; keeping every decoded photo again measured 180 MiB.
    assert_within("photo page", report.peak, 100);
    if std::env::var_os("LUMEN_KEEP_MEMORY_PAGES").is_none() {
        let _ = fs::remove_dir_all(&dir);
    }
}

#[test]
fn a_script_heavy_application_stays_within_its_memory_budget() {
    let dir = scratch_dir("app");
    let report = render(&dir, &app_page(&dir));
    // The script adds 3,000 elements: fewer nodes means it did not run, and its memory with it.
    assert!(
        report.nodes >= 3000,
        "the script did not run: {} nodes",
        report.nodes
    );
    // Measured at 105-110 MiB.
    assert_within("application page", report.peak, 170);
    let _ = fs::remove_dir_all(&dir);
}
