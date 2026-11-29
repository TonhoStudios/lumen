#![forbid(unsafe_code)]

//! Offline Web Platform Tests (`WPT`) reference-test harness and versioned JSON/Markdown
//! dashboard generator for Lumen.

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use lumen_limits::ResourceLimits;

use crate::{fnv1a_64, render_html_to_png, RenderOptions};

/// Canonical WPT-compatible test areas tracked by Lumen's conformance dashboard.
pub const WPT_AREAS: [(&str, &str); 12] = [
    ("html-syntax", "html/syntax"),
    ("css-box", "css/css-box"),
    ("css-flexbox", "css/css-flexbox"),
    ("css-grid", "css/css-grid"),
    ("css-selectors", "css/selectors"),
    ("css-media-vars", "css/media-vars"),
    ("dom-script", "dom/nodes"),
    ("canvas-css-math", "css/canvas-math"),
    ("svg-transforms-storage", "svg/transforms-storage"),
    ("animations-shadows-dom", "css/animations-shadows-dom"),
    ("live-web-interactivity", "web/live-interactivity"),
    ("modern-apps", "web/modern-apps"),
];

/// Result of running a single `<case>.html` vs `<case>-ref.html` WPT reftest pair.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WptCaseResult {
    pub area: String,
    pub name: String,
    pub passed: bool,
    pub diff_pixels: usize,
    pub total_pixels: usize,
    pub test_hash: u64,
    pub ref_hash: u64,
    pub error: Option<String>,
}

/// Aggregated pass/fail statistics for one WPT specification area.
#[derive(Debug, Clone, PartialEq)]
pub struct WptAreaSummary {
    pub area: String,
    pub passed: usize,
    pub total: usize,
    pub pass_rate_percent: f64,
}

/// Complete report produced by [`run_wpt_suite`].
#[derive(Debug, Clone, PartialEq)]
pub struct WptSuiteReport {
    pub engine_version: String,
    pub viewport_width: u32,
    pub viewport_height: u32,
    pub total_passed: usize,
    pub total_cases: usize,
    pub overall_pass_rate_percent: f64,
    pub areas: Vec<WptAreaSummary>,
    pub cases: Vec<WptCaseResult>,
}

/// Executes all WPT-style reftest pairs located under `suites_root` (`<area>/<name>.html` paired
/// with `<area>/<name>-ref.html`) at `400x300` viewport resolution and aggregates area pass rates.
pub fn run_wpt_suite(suites_root: &Path) -> Result<WptSuiteReport, String> {
    let options = RenderOptions {
        width: 400,
        height: 300,
        limits: ResourceLimits::default(),
    };
    run_wpt_suite_with_options(suites_root, &options)
}

/// Executes all WPT-style reftest pairs under `suites_root` using custom [`RenderOptions`].
pub fn run_wpt_suite_with_options(
    suites_root: &Path,
    options: &RenderOptions,
) -> Result<WptSuiteReport, String> {
    if !suites_root.is_dir() {
        return Err(format!(
            "WPT suites directory not found: {}",
            suites_root.display()
        ));
    }

    let mut areas = Vec::new();
    let mut cases = Vec::new();
    let mut total_passed = 0usize;
    let mut total_cases = 0usize;

    for (dir_name, canonical_area) in WPT_AREAS {
        let area_dir = suites_root.join(dir_name);
        let pairs = collect_area_pairs(&area_dir)?;
        let mut area_passed = 0usize;

        for (case_name, test_path, ref_path) in pairs {
            total_cases += 1;
            let result = evaluate_pair(canonical_area, &case_name, &test_path, &ref_path, options);
            if result.passed {
                area_passed += 1;
                total_passed += 1;
            }
            cases.push(result);
        }

        let area_total = cases.iter().filter(|c| c.area == canonical_area).count();
        let rate = percentage(area_passed, area_total);
        areas.push(WptAreaSummary {
            area: canonical_area.to_string(),
            passed: area_passed,
            total: area_total,
            pass_rate_percent: rate,
        });
    }

    Ok(WptSuiteReport {
        engine_version: env!("CARGO_PKG_VERSION").to_string(),
        viewport_width: options.width,
        viewport_height: options.height,
        total_passed,
        total_cases,
        overall_pass_rate_percent: percentage(total_passed, total_cases),
        areas,
        cases,
    })
}

/// Formats `report` as deterministic, indented JSON suitable for versioned `tests/wpt/dashboard.json`.
#[must_use]
pub fn render_wpt_json(report: &WptSuiteReport) -> String {
    let mut out = String::with_capacity(2048);
    out.push_str("{\n");
    let _ = writeln!(
        out,
        "  \"engine_version\": \"{}\",",
        escape_json(&report.engine_version)
    );
    let _ = writeln!(out, "  \"viewport\": {{");
    let _ = writeln!(out, "    \"width\": {},", report.viewport_width);
    let _ = writeln!(out, "    \"height\": {}", report.viewport_height);
    out.push_str("  },\n");
    let _ = writeln!(out, "  \"total_passed\": {},", report.total_passed);
    let _ = writeln!(out, "  \"total_cases\": {},", report.total_cases);
    let _ = writeln!(
        out,
        "  \"overall_pass_rate_percent\": {:.2},",
        report.overall_pass_rate_percent
    );
    out.push_str("  \"areas\": [\n");
    for (idx, area) in report.areas.iter().enumerate() {
        let comma = if idx + 1 < report.areas.len() {
            ","
        } else {
            ""
        };
        out.push_str("    {\n");
        let _ = writeln!(out, "      \"area\": \"{}\",", escape_json(&area.area));
        let _ = writeln!(out, "      \"passed\": {},", area.passed);
        let _ = writeln!(out, "      \"total\": {},", area.total);
        let _ = writeln!(
            out,
            "      \"pass_rate_percent\": {:.2}",
            area.pass_rate_percent
        );
        let _ = writeln!(out, "    }}{comma}");
    }
    out.push_str("  ],\n");
    out.push_str("  \"cases\": [\n");
    for (idx, case) in report.cases.iter().enumerate() {
        let comma = if idx + 1 < report.cases.len() {
            ","
        } else {
            ""
        };
        out.push_str("    {\n");
        let _ = writeln!(out, "      \"area\": \"{}\",", escape_json(&case.area));
        let _ = writeln!(out, "      \"name\": \"{}\",", escape_json(&case.name));
        let _ = writeln!(out, "      \"passed\": {},", case.passed);
        let _ = writeln!(out, "      \"diff_pixels\": {},", case.diff_pixels);
        let _ = writeln!(out, "      \"total_pixels\": {},", case.total_pixels);
        let _ = writeln!(out, "      \"test_hash\": \"0x{:016x}\",", case.test_hash);
        let _ = writeln!(out, "      \"ref_hash\": \"0x{:016x}\"", case.ref_hash);
        let _ = writeln!(out, "    }}{comma}");
    }
    out.push_str("  ]\n");
    out.push_str("}\n");
    out
}

/// Formats `report` as a versioned Markdown compliance table suitable for `tests/wpt/dashboard.md`.
#[must_use]
pub fn render_wpt_markdown(report: &WptSuiteReport) -> String {
    let mut out = String::with_capacity(2048);
    let _ = writeln!(
        out,
        "# Lumen WPT Non-JS Reftest Conformance Dashboard (`v{}`)",
        report.engine_version
    );
    out.push('\n');
    let _ = writeln!(
        out,
        "- **Overall Pass Rate:** `{}/{}` (`{:.2}%`)",
        report.total_passed, report.total_cases, report.overall_pass_rate_percent
    );
    let _ = writeln!(
        out,
        "- **Viewport:** `{}x{}` RGBA8 deterministic CPU rasterization",
        report.viewport_width, report.viewport_height
    );
    out.push('\n');
    out.push_str("## Pass Rate by Specification Area\n\n");
    out.push_str("| Area | Passed | Total | Pass Rate |\n");
    out.push_str("| :--- | ---: | ---: | ---: |\n");
    for area in &report.areas {
        let _ = writeln!(
            out,
            "| `{}` | {} | {} | `{:.2}%` |",
            area.area, area.passed, area.total, area.pass_rate_percent
        );
    }
    out.push('\n');
    out.push_str("## Individual Cases\n\n");
    out.push_str("| Area | Case | Status | Diff Pixels | Test FNV-1a | Ref FNV-1a |\n");
    out.push_str("| :--- | :--- | :---: | ---: | :--- | :--- |\n");
    for case in &report.cases {
        let status = if case.passed { "PASS" } else { "FAIL" };
        let _ = writeln!(
            out,
            "| `{}` | `{}` | {} | {} / {} | `0x{:016x}` | `0x{:016x}` |",
            case.area,
            case.name,
            status,
            case.diff_pixels,
            case.total_pixels,
            case.test_hash,
            case.ref_hash
        );
    }
    out
}

fn collect_area_pairs(area_dir: &Path) -> Result<Vec<(String, PathBuf, PathBuf)>, String> {
    if !area_dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut test_files = Vec::new();
    let entries = fs::read_dir(area_dir)
        .map_err(|err| format!("failed to read WPT area dir {}: {err}", area_dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|err| format!("failed to list WPT entry: {err}"))?;
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(fname) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if fname.ends_with(".html") && !fname.ends_with("-ref.html") {
            let stem = fname.trim_end_matches(".html");
            let ref_path = area_dir.join(format!("{stem}-ref.html"));
            if ref_path.is_file() {
                test_files.push((stem.to_string(), path, ref_path));
            }
        }
    }
    test_files.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(test_files)
}

fn evaluate_pair(
    area: &str,
    name: &str,
    test_path: &Path,
    ref_path: &Path,
    options: &RenderOptions,
) -> WptCaseResult {
    let total_pixels = (options.width as usize).saturating_mul(options.height as usize);
    let Ok(test_html) = fs::read_to_string(test_path) else {
        return WptCaseResult {
            area: area.to_string(),
            name: name.to_string(),
            passed: false,
            diff_pixels: total_pixels,
            total_pixels,
            test_hash: 0,
            ref_hash: 0,
            error: Some("failed to read test file".to_string()),
        };
    };
    let Ok(ref_html) = fs::read_to_string(ref_path) else {
        return WptCaseResult {
            area: area.to_string(),
            name: name.to_string(),
            passed: false,
            diff_pixels: total_pixels,
            total_pixels,
            test_hash: 0,
            ref_hash: 0,
            error: Some("failed to read reference file".to_string()),
        };
    };

    let test_out = match render_html_to_png(&test_html, options) {
        Ok(out) => out,
        Err(err) => {
            return WptCaseResult {
                area: area.to_string(),
                name: name.to_string(),
                passed: false,
                diff_pixels: total_pixels,
                total_pixels,
                test_hash: 0,
                ref_hash: 0,
                error: Some(err.to_string()),
            };
        }
    };
    let ref_out = match render_html_to_png(&ref_html, options) {
        Ok(out) => out,
        Err(err) => {
            return WptCaseResult {
                area: area.to_string(),
                name: name.to_string(),
                passed: false,
                diff_pixels: total_pixels,
                total_pixels,
                test_hash: fnv1a_64(&test_out.framebuffer.pixels),
                ref_hash: 0,
                error: Some(err.to_string()),
            };
        }
    };

    let test_px = &test_out.framebuffer.pixels;
    let ref_px = &ref_out.framebuffer.pixels;
    let test_hash = fnv1a_64(test_px);
    let ref_hash = fnv1a_64(ref_px);

    let mut diff_pixels = 0usize;
    for (a, b) in test_px
        .as_chunks::<4>()
        .0
        .iter()
        .zip(ref_px.as_chunks::<4>().0.iter())
    {
        if a != b {
            diff_pixels += 1;
        }
    }

    WptCaseResult {
        area: area.to_string(),
        name: name.to_string(),
        passed: diff_pixels == 0 && test_px.len() == ref_px.len(),
        diff_pixels,
        total_pixels,
        test_hash,
        ref_hash,
        error: None,
    }
}

fn percentage(passed: usize, total: usize) -> f64 {
    if total == 0 {
        0.0
    } else {
        (passed as f64 / total as f64) * 100.0
    }
}

fn escape_json(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out
}
