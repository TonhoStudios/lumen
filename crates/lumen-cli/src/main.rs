#![forbid(unsafe_code)]

//! Command-line interface for Lumen headless rendering and benchmarks.

// Allocation goes through mimalloc, as in every Lumen executable.
use lumen_alloc as _;

use std::env;
use std::fmt::Write as _;
use std::fs;
use std::path::Path;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use lumen_engine::{
    fnv1a_64, render_html_to_png, render_url_to_png, render_wpt_json, render_wpt_markdown,
    run_wpt_suite, NavigatorSession, RenderOptions,
};
use lumen_error::{
    install_panic_hook, record, ErrorTier, LumenError, ScopedThreadLogDir, Subsystem,
};
use lumen_limits::ResourceLimits;
use lumen_window::{NativeWindow, WindowBackend, WindowConfig};

const VERSION: &str = env!("CARGO_PKG_VERSION");
const DEFAULT_WARMUPS: usize = 3;
const DEFAULT_ITERATIONS: usize = 20;
const TARGET_MEDIAN_MS: f64 = 15.0;

#[derive(Debug, Clone, PartialEq, Eq)]
enum CliCommand {
    Help,
    Version,
    Render {
        input: String,
        output: String,
        width: u32,
        height: u32,
        /// Virtual milliseconds of timers to run before capturing a URL (0: capture at load).
        settle_ms: u64,
        /// Print the peak memory of the process after rendering.
        report_memory: bool,
    },
    Open {
        input: String,
        width: u32,
        height: u32,
    },
    Bench {
        iterations: usize,
        width: u32,
        height: u32,
    },
    Wpt {
        suite_dir: String,
        output_json: Option<String>,
        output_md: Option<String>,
        strict: bool,
    },
    Worker,
}

fn main() -> ExitCode {
    if lumen_engine::maybe_run_sandbox_worker_from_env() {
        return ExitCode::SUCCESS;
    }
    install_panic_hook();
    let args: Vec<String> = env::args().collect();
    match run(&args[1..]) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: &[String]) -> Result<(), String> {
    match parse_cli_args(args)? {
        CliCommand::Help => {
            print_help();
            Ok(())
        }
        CliCommand::Version => {
            println!("lumen-cli {VERSION}");
            Ok(())
        }
        CliCommand::Render {
            input,
            output,
            width,
            height,
            settle_ms,
            report_memory,
        } => {
            // Rendering runs in this process, which may read the system's fonts.
            lumen_font::enable_system_fallback_fonts();
            run_render(&input, &output, width, height, settle_ms).map(|()| {
                if report_memory {
                    report_peak_memory();
                }
            })
        }
        CliCommand::Open {
            input,
            width,
            height,
        } => {
            lumen_font::enable_system_fallback_fonts();
            run_open(&input, width, height)
        }
        CliCommand::Bench {
            iterations,
            width,
            height,
        } => run_bench(iterations, width, height),
        CliCommand::Wpt {
            suite_dir,
            output_json,
            output_md,
            strict,
        } => run_wpt(
            &suite_dir,
            output_json.as_deref(),
            output_md.as_deref(),
            strict,
        ),
        CliCommand::Worker => run_worker(),
    }
}

fn parse_cli_args(args: &[String]) -> Result<CliCommand, String> {
    let Some(first) = args.first() else {
        return Err("missing subcommand; run 'lumen-cli --help' for usage".to_string());
    };

    match first.as_str() {
        "--help" | "-h" | "help" => Ok(CliCommand::Help),
        "--version" | "-V" => Ok(CliCommand::Version),
        "render" => parse_render_args(&args[1..]),
        "open" => parse_open_args(&args[1..]),
        "bench" => parse_bench_args(&args[1..]),
        "wpt" => parse_wpt_args(&args[1..]),
        "worker" => {
            if args.len() > 1 {
                if args[1] == "--help" || args[1] == "-h" {
                    return Ok(CliCommand::Help);
                }
                return Err(format!("unknown argument '{}' for 'worker'", args[1]));
            }
            Ok(CliCommand::Worker)
        }
        other => Err(format!("unknown subcommand '{other}' (see --help)")),
    }
}

fn parse_render_args(args: &[String]) -> Result<CliCommand, String> {
    let mut width = 800u32;
    let mut height = 600u32;
    let mut settle_ms = 0u64;
    let mut report_memory = false;
    let mut positional: Vec<String> = Vec::new();
    let mut idx = 0usize;

    while idx < args.len() {
        let arg = &args[idx];
        if arg == "--help" || arg == "-h" {
            return Ok(CliCommand::Help);
        }
        if arg == "--width" {
            let val = args.get(idx + 1).ok_or("missing value for --width")?;
            width = parse_positive_u32(val, "--width")?;
            idx += 2;
        } else if arg == "--height" {
            let val = args.get(idx + 1).ok_or("missing value for --height")?;
            height = parse_positive_u32(val, "--height")?;
            idx += 2;
        } else if let Some(val) = arg.strip_prefix("--width=") {
            width = parse_positive_u32(val, "--width")?;
            idx += 1;
        } else if let Some(val) = arg.strip_prefix("--height=") {
            height = parse_positive_u32(val, "--height")?;
            idx += 1;
        } else if arg == "--report-memory" {
            report_memory = true;
            idx += 1;
        } else if arg == "--settle" {
            let val = args.get(idx + 1).ok_or("missing value for --settle")?;
            settle_ms = u64::from(parse_positive_u32(val, "--settle")?);
            idx += 2;
        } else if arg.starts_with('-') {
            return Err(format!("unknown flag '{arg}' for 'render'"));
        } else {
            positional.push(arg.clone());
            idx += 1;
        }
    }

    if positional.len() != 2 {
        return Err("render requires <input.html> <output.png> (see --help)".to_string());
    }

    Ok(CliCommand::Render {
        input: positional.remove(0),
        output: positional.remove(0),
        width,
        height,
        settle_ms,
        report_memory,
    })
}

/// Prints the peak memory of this process, for memory budgets (`--report-memory`).
fn report_peak_memory() {
    match lumen_window::peak_memory_bytes() {
        Some(bytes) => println!("Peak memory: {bytes} bytes"),
        None => println!("Peak memory: unknown"),
    }
}

fn parse_open_args(args: &[String]) -> Result<CliCommand, String> {
    let mut width = 800u32;
    let mut height = 600u32;
    let mut positional: Vec<String> = Vec::new();
    let mut idx = 0usize;

    while idx < args.len() {
        let arg = &args[idx];
        if arg == "--help" || arg == "-h" {
            return Ok(CliCommand::Help);
        }
        if arg == "--width" {
            let val = args.get(idx + 1).ok_or("missing value for --width")?;
            width = parse_positive_u32(val, "--width")?;
            idx += 2;
        } else if arg == "--height" {
            let val = args.get(idx + 1).ok_or("missing value for --height")?;
            height = parse_positive_u32(val, "--height")?;
            idx += 2;
        } else if let Some(val) = arg.strip_prefix("--width=") {
            width = parse_positive_u32(val, "--width")?;
            idx += 1;
        } else if let Some(val) = arg.strip_prefix("--height=") {
            height = parse_positive_u32(val, "--height")?;
            idx += 1;
        } else if arg.starts_with('-') {
            return Err(format!("unknown flag '{arg}' for 'open'"));
        } else {
            positional.push(arg.clone());
            idx += 1;
        }
    }

    if positional.len() != 1 {
        return Err("open requires <input.html> (see --help)".to_string());
    }

    Ok(CliCommand::Open {
        input: positional.remove(0),
        width,
        height,
    })
}

fn parse_bench_args(args: &[String]) -> Result<CliCommand, String> {
    let mut iterations = DEFAULT_ITERATIONS;
    let mut width = 800u32;
    let mut height = 600u32;
    let mut idx = 0usize;

    while idx < args.len() {
        let arg = &args[idx];
        if arg == "--help" || arg == "-h" {
            return Ok(CliCommand::Help);
        }
        if arg == "--iterations" {
            let val = args.get(idx + 1).ok_or("missing value for --iterations")?;
            iterations = parse_positive_usize(val, "--iterations")?;
            idx += 2;
        } else if arg == "--width" {
            let val = args.get(idx + 1).ok_or("missing value for --width")?;
            width = parse_positive_u32(val, "--width")?;
            idx += 2;
        } else if arg == "--height" {
            let val = args.get(idx + 1).ok_or("missing value for --height")?;
            height = parse_positive_u32(val, "--height")?;
            idx += 2;
        } else if let Some(val) = arg.strip_prefix("--iterations=") {
            iterations = parse_positive_usize(val, "--iterations")?;
            idx += 1;
        } else if let Some(val) = arg.strip_prefix("--width=") {
            width = parse_positive_u32(val, "--width")?;
            idx += 1;
        } else if let Some(val) = arg.strip_prefix("--height=") {
            height = parse_positive_u32(val, "--height")?;
            idx += 1;
        } else {
            return Err(format!("unknown argument '{arg}' for 'bench'"));
        }
    }

    Ok(CliCommand::Bench {
        iterations,
        width,
        height,
    })
}

fn parse_wpt_args(args: &[String]) -> Result<CliCommand, String> {
    let mut suite_dir = "tests/wpt/suites".to_string();
    let mut output_json: Option<String> = None;
    let mut output_md: Option<String> = None;
    let mut strict = false;
    let mut idx = 0usize;

    while idx < args.len() {
        let arg = &args[idx];
        if arg == "--help" || arg == "-h" {
            return Ok(CliCommand::Help);
        }
        if arg == "--suite" {
            suite_dir = args
                .get(idx + 1)
                .ok_or("missing value for --suite")?
                .clone();
            idx += 2;
        } else if let Some(val) = arg.strip_prefix("--suite=") {
            suite_dir = val.to_string();
            idx += 1;
        } else if arg == "--output-json" {
            output_json = Some(
                args.get(idx + 1)
                    .ok_or("missing value for --output-json")?
                    .clone(),
            );
            idx += 2;
        } else if let Some(val) = arg.strip_prefix("--output-json=") {
            output_json = Some(val.to_string());
            idx += 1;
        } else if arg == "--output-md" {
            output_md = Some(
                args.get(idx + 1)
                    .ok_or("missing value for --output-md")?
                    .clone(),
            );
            idx += 2;
        } else if let Some(val) = arg.strip_prefix("--output-md=") {
            output_md = Some(val.to_string());
            idx += 1;
        } else if arg == "--strict" {
            strict = true;
            idx += 1;
        } else {
            return Err(format!("unknown argument '{arg}' for 'wpt'"));
        }
    }

    Ok(CliCommand::Wpt {
        suite_dir,
        output_json,
        output_md,
        strict,
    })
}

fn parse_positive_u32(raw: &str, flag: &str) -> Result<u32, String> {
    let val = raw
        .parse::<u32>()
        .map_err(|_| format!("invalid integer '{raw}' for {flag}"))?;
    if val == 0 {
        return Err(format!("{flag} must be greater than zero"));
    }
    Ok(val)
}

fn parse_positive_usize(raw: &str, flag: &str) -> Result<usize, String> {
    let val = raw
        .parse::<usize>()
        .map_err(|_| format!("invalid positive integer '{raw}' for {flag}"))?;
    if val == 0 {
        return Err(format!("{flag} must be greater than zero"));
    }
    Ok(val)
}

fn looks_like_url(input: &str) -> bool {
    let lower = input.to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("file://")
}

/// Runs the timers of `session` for `settle_ms` of virtual time, drawing a few frames on the way.
///
/// Animations start in the frame that first shows their element. With a single frame at the end,
/// whatever a script inserted with an entrance animation would be captured at its first instant,
/// usually transparent.
fn settle_with_frames(
    session: &mut NavigatorSession,
    settle_ms: u64,
    warnings: &mut Vec<LumenError>,
) {
    let stage_ms = settle_ms.div_ceil(4).max(500);
    let mut remaining = settle_ms;
    while remaining > 0 {
        let stage = stage_ms.min(remaining);
        remaining -= stage;
        match session.settle_timers(stage, 16) {
            Ok(timer_warnings) => warnings.extend(timer_warnings),
            Err(err) => {
                warnings.push(err);
                return;
            }
        }
    }
}

/// Loads `input` in a navigation session and runs its timers for `settle_ms` of virtual time in
/// 16 ms frames, so pages that build themselves after loading are captured.
fn render_settled(
    input: &str,
    options: RenderOptions,
    settle_ms: u64,
) -> Result<lumen_engine::RenderOutput, String> {
    let started = Instant::now();
    let mut session = NavigatorSession::new(options);
    session.enable_interactive_fetch();
    let mut warnings = session
        .load_url(input)
        .map_err(|err| format!("failed to render '{input}': {err}"))?
        .warnings
        .clone();
    settle_with_frames(&mut session, settle_ms, &mut warnings);
    if std::env::var_os("LUMEN_DUMP_BODY").is_some() {
        for line in session.console_logs() {
            eprintln!("CONSOLE: {line}");
        }
        match session.eval_script("JSON.stringify({title: document.title, body: document.body ? document.body.innerHTML : ''})") {
            Ok(dump) => eprintln!("DUMP: {}", dump.to_js_string()),
            Err(err) => eprintln!("DUMP failed: {err}"),
        }
    }
    // An expression to look at the loaded page with, for diagnosing how it was laid out.
    if let Ok(expression) = std::env::var("LUMEN_EVAL") {
        match session.eval_script(&expression) {
            Ok(value) => eprintln!("EVAL: {}", value.to_js_string()),
            Err(err) => eprintln!("EVAL failed: {err}"),
        }
    }
    let mut rendered = session
        .into_last_output()
        .ok_or_else(|| format!("failed to render '{input}': no output after settling"))?;
    rendered.warnings = warnings;
    // The last frame's own time leaves out loading and every frame before it.
    report_settled_time(&mut rendered.metrics, started.elapsed());
    Ok(rendered)
}

/// Whether every RGBA pixel of `pixels` has the same color.
fn is_uniform_image(pixels: &[u8]) -> bool {
    let (pixels, rest) = pixels.as_chunks::<4>();
    let Some(first) = pixels.first() else {
        return false;
    };
    rest.is_empty() && pixels.iter().all(|pixel| pixel == first)
}

/// The note for a page that may have come out blank.
fn blank_page_note(nodes: usize, boxes: usize, pixels: &[u8]) -> Option<String> {
    if nodes >= 100 && boxes <= 10 {
        Some(format!(
            "Note: page rendered with {nodes} DOM nodes but only {boxes} layout boxes (possible blank page)"
        ))
    } else if is_uniform_image(pixels) {
        Some(format!(
            "Note: page rendered with {nodes} DOM nodes and {boxes} layout boxes but every pixel has the same color (possible blank page)"
        ))
    } else {
        None
    }
}

/// Distinguish a page without any drawing commands from one that painted a
/// uniform surface. Never persist DOM text, URLs or the contents of the pixels.
fn report_blank_frame(
    note: &str,
    display: &lumen_display::DisplayList,
    guarded: &std::collections::BTreeMap<&'static str, u32>,
) -> LumenError {
    let transparent = display.items.iter().filter(|item| {
        matches!(item, lumen_display::DisplayItem::PushOpacity { opacity } if *opacity == 0.0)
    }).count();
    let mut detail = format!(
        "{note} ({} display items, {} glyphs, {transparent} zero-opacity groups)",
        display.items.len(),
        display.glyphs.len()
    );
    if !guarded.is_empty() {
        use std::fmt::Write;
        detail.push_str(" Diagnostics inside try blocks (may include feature probes):");
        for (code, count) in guarded {
            let _ = write!(detail, " {code}={count}");
        }
    }
    record(
        ErrorTier::Low,
        Subsystem::Cli,
        "CLI_POSSIBLE_BLANK_FRAME",
        detail,
    )
}

/// Makes the metrics of a settled render hold the time of loading and of every frame.
fn report_settled_time(metrics: &mut lumen_engine::RenderMetrics, total: Duration) {
    metrics.elapsed_micros = total.as_micros();
}

fn run_render(
    input: &str,
    output: &str,
    width: u32,
    height: u32,
    settle_ms: u64,
) -> Result<(), String> {
    let options = RenderOptions {
        width,
        height,
        limits: device_browsing_limits(),
    };
    let error_capture = lumen_error::ScopedErrorCapture::start();
    let mut rendered = if settle_ms > 0 && looks_like_url(input) {
        render_settled(input, options, settle_ms)?
    } else if looks_like_url(input) {
        render_url_to_png(input, &options)
            .map_err(|err| format!("failed to render '{input}': {err}"))?
    } else {
        let html = match fs::read_to_string(input) {
            Ok(text) => text,
            Err(err) => {
                let recorded = record(
                    ErrorTier::Medium,
                    Subsystem::Cli,
                    "CLI_READ_FAILED",
                    format!("failed to read input HTML: {err}"),
                );
                return Err(format!("cannot read '{input}': {recorded}"));
            }
        };

        render_html_to_png(&html, &options)
            .map_err(|err| format!("failed to render '{input}': {err}"))?
    };
    let (captured, guarded) = error_capture.finish_with_guarded_counts();
    merge_captured_errors(&mut rendered.warnings, captured);

    if let Err(err) = fs::write(output, &rendered.png_data) {
        let recorded = record(
            ErrorTier::Medium,
            Subsystem::Cli,
            "CLI_WRITE_FAILED",
            format!("failed to write output PNG: {err}"),
        );
        return Err(format!("cannot write '{output}': {recorded}"));
    }

    let ms = rendered.metrics.elapsed_micros as f64 / 1000.0;
    let nodes = rendered.metrics.dom_nodes;
    let boxes = rendered.metrics.layout_boxes;
    let png_bytes = rendered.metrics.png_bytes;
    println!(
        "Rendered {input} -> {output} \
         ({width}x{height}, {ms:.3} ms, {nodes} nodes, {boxes} boxes, {png_bytes} bytes)"
    );
    if let Some(note) = blank_page_note(nodes, boxes, &rendered.framebuffer.pixels) {
        let diagnostic = report_blank_frame(&note, &rendered.display_list, &guarded);
        println!("{}", diagnostic.message);
    }
    if !rendered.warnings.is_empty() {
        let mut grouped: Vec<(String, usize)> = Vec::new();
        for w in &rendered.warnings {
            let line = w.to_string();
            if let Some(entry) = grouped.iter_mut().find(|(msg, _)| *msg == line) {
                entry.1 += 1;
            } else {
                grouped.push((line, 1));
            }
        }
        println!(
            "Warnings: {} ({} unique)",
            rendered.warnings.len(),
            grouped.len()
        );
        for (msg, count) in grouped {
            if count > 1 {
                println!("  - {msg} (x{count})");
            } else {
                println!("  - {msg}");
            }
        }
    }
    Ok(())
}

/// Merges `medium`+ errors recorded on the render thread (such as `CONSOLE_ERROR`,
/// `SCRIPT_UNHANDLED_REJECTION`, `SCRIPT_LISTENER_ERROR`, `JSON_SYNTAX_ERROR`, and
/// `SCRIPT_SYNTAX_ERROR`) into `warnings`, skipping entries already represented there.
fn merge_captured_errors(warnings: &mut Vec<LumenError>, captured: Vec<LumenError>) {
    let existing = warnings.clone();
    for err in captured {
        let already_present = existing.iter().any(|w| {
            w.tier == err.tier
                && w.subsystem == err.subsystem
                && w.code == err.code
                && (w.message == err.message
                    || w.message.starts_with(&err.message)
                    || w.message.ends_with(&err.message))
        });
        if !already_present {
            warnings.push(err);
        }
    }
}

/// The browsing profile sized to this machine's memory. Benchmarks keep the fixed profile so
/// their numbers compare across machines.
fn device_browsing_limits() -> ResourceLimits {
    ResourceLimits::browsing_for_device(lumen_window::physical_memory_bytes())
}

/// The window borrows the session's initial frame only for presentation.
fn initial_window_output(
    session: &NavigatorSession,
) -> Result<&lumen_engine::RenderOutput, String> {
    session.last_output().ok_or_else(|| {
        record(
            ErrorTier::High,
            Subsystem::Cli,
            "CLI_MISSING_INITIAL_FRAME",
            "no frame available after loading the page",
        )
        .message
    })
}

fn run_open(input: &str, width: u32, height: u32) -> Result<(), String> {
    let limits = device_browsing_limits();
    let options = RenderOptions {
        width,
        height,
        limits,
    };
    let mut session = NavigatorSession::new(options);
    if looks_like_url(input) {
        session.load_url(input)
    } else {
        session.load_file(input)
    }
    .map_err(|err| format!("failed to open '{input}': {err}"))?;
    let initial = initial_window_output(&session)?;

    let mut window = NativeWindow::open(WindowConfig {
        title: format!("Lumen — {}", session.current_label()),
        width,
        height,
        limits,
    })
    .map_err(|err| format!("failed to open native window: {err}"))?;

    window
        .present(&initial.framebuffer)
        .map_err(|err| format!("failed to present initial frame: {err}"))?;

    session
        .run_window(window, |err| {
            eprintln!("warning: navigation/render error: {err}")
        })
        .map_err(|err| format!("window error: {err}"))
}

fn run_bench(iterations: usize, width: u32, height: u32) -> Result<(), String> {
    let _log_scope = ScopedThreadLogDir::new_temp("lumen_cli_bench");
    let html = build_benchmark_html();
    let options = RenderOptions {
        width,
        height,
        limits: ResourceLimits::browsing(),
    };

    for _ in 0..DEFAULT_WARMUPS {
        if let Err(err) = render_html_to_png(&html, &options) {
            return Err(format!("benchmark warmup failed: {err}"));
        }
    }

    let mut timings_micros = Vec::with_capacity(iterations);
    let mut reference_hash = None;
    let mut last_metrics = None;
    let mut last_fb_bytes = 0usize;
    let mut warning_count = 0usize;

    for run_idx in 0..iterations {
        let start = Instant::now();
        let out = match render_html_to_png(&html, &options) {
            Ok(out) => out,
            Err(err) => return Err(format!("benchmark iteration {} failed: {err}", run_idx + 1)),
        };
        let elapsed = start.elapsed().as_micros();
        let hash = fnv1a_64(&out.png_data);
        if let Some(expected) = reference_hash {
            if hash != expected {
                let run_num = run_idx + 1;
                return Err(format!(
                    "non-deterministic PNG hash at iteration {run_num}: \
                     0x{hash:016x} != 0x{expected:016x}"
                ));
            }
        } else {
            reference_hash = Some(hash);
        }
        timings_micros.push(elapsed);
        last_metrics = Some(out.metrics);
        last_fb_bytes = out.framebuffer.pixels.len();
        warning_count = out.warnings.len();
    }

    let html_len = html.len();
    println!(
        "Lumen Benchmark ({width}x{height}, {html_len} bytes HTML+CSS, \
         {DEFAULT_WARMUPS} warmups, {iterations} runs)"
    );
    for (idx, micros) in timings_micros.iter().enumerate() {
        let ms = *micros as f64 / 1000.0;
        let run_num = idx + 1;
        println!("  run {run_num:>2}: {ms:.3} ms");
    }

    let mut sorted = timings_micros;
    sorted.sort_unstable();
    let min_ms = sorted[0] as f64 / 1000.0;
    let max_ms = sorted[sorted.len() - 1] as f64 / 1000.0;
    let median_ms = compute_median_ms(&sorted);
    let total_micros: u128 = sorted.iter().sum();
    let avg_ms = (total_micros as f64) / (iterations as f64) / 1000.0;
    let metrics = last_metrics.unwrap_or_default();
    let hash = reference_hash.unwrap_or(0);
    let rss = read_rss_summary();
    let budget_status = if median_ms < TARGET_MEDIAN_MS {
        "PASS"
    } else {
        "OVER_BUDGET"
    };

    println!("Summary:");
    println!("  min:    {min_ms:.3} ms");
    println!("  median: {median_ms:.3} ms");
    println!("  avg:    {avg_ms:.3} ms");
    println!("  max:    {max_ms:.3} ms");
    println!("  target (< {TARGET_MEDIAN_MS:.1} ms): {budget_status}");
    println!("Metrics:");
    println!("  dom_nodes:         {}", metrics.dom_nodes);
    println!("  layout_boxes:      {}", metrics.layout_boxes);
    println!("  display_items:     {}", metrics.display_items);
    println!("  positioned_glyphs: {}", metrics.positioned_glyphs);
    println!("  ipc_frame_bytes:   {}", metrics.ipc_frame_bytes);
    println!("  framebuffer_bytes: {last_fb_bytes}");
    println!("  png_bytes:         {}", metrics.png_bytes);
    println!("  warnings:          {warning_count}");
    println!("  png_fnv1a_64:      0x{hash:016x}");
    println!("  rss:               {rss}");

    Ok(())
}

fn run_wpt(
    suite_dir: &str,
    output_json: Option<&str>,
    output_md: Option<&str>,
    strict: bool,
) -> Result<(), String> {
    let report = run_wpt_suite(Path::new(suite_dir))?;
    println!(
        "Lumen WPT Non-JS Reftest Suite (v{}, {}x{}): {}/{} passed ({:.2}%)",
        report.engine_version,
        report.viewport_width,
        report.viewport_height,
        report.total_passed,
        report.total_cases,
        report.overall_pass_rate_percent
    );
    for area in &report.areas {
        println!(
            "  {:<16} {}/{} ({:.2}%)",
            area.area, area.passed, area.total, area.pass_rate_percent
        );
    }

    if let Some(json_path) = output_json {
        write_wpt_report_file(json_path, &render_wpt_json(&report))?;
        println!("Wrote JSON dashboard -> {json_path}");
    }
    if let Some(md_path) = output_md {
        write_wpt_report_file(md_path, &render_wpt_markdown(&report))?;
        println!("Wrote Markdown dashboard -> {md_path}");
    }

    if strict && report.total_passed != report.total_cases {
        return Err(format!(
            "WPT strict check failed: {}/{} passed",
            report.total_passed, report.total_cases
        ));
    }
    Ok(())
}

fn write_wpt_report_file(path: &str, contents: &str) -> Result<(), String> {
    let p = Path::new(path);
    if let Some(parent) = p.parent().filter(|parent| !parent.as_os_str().is_empty()) {
        fs::create_dir_all(parent).map_err(|err| {
            format!(
                "cannot create parent directory '{}': {err}",
                parent.display()
            )
        })?;
    }
    fs::write(p, contents).map_err(|err| format!("cannot write '{}': {err}", p.display()))
}

fn run_worker() -> Result<(), String> {
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    lumen_engine::run_content_worker_over_streams(
        stdin.lock(),
        stdout.lock(),
        device_browsing_limits(),
    )
    .map_err(|err| format!("sandbox worker failed: {err}"))
}

fn compute_median_ms(sorted_micros: &[u128]) -> f64 {
    let n = sorted_micros.len();
    if n == 0 {
        return 0.0;
    }
    if n.is_multiple_of(2) {
        let sum = sorted_micros[n / 2 - 1] + sorted_micros[n / 2];
        (sum as f64) / 2000.0
    } else {
        (sorted_micros[n / 2] as f64) / 1000.0
    }
}

fn build_benchmark_html() -> String {
    let mut html = String::with_capacity(32 * 1024);
    html.push_str(
        r#"<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<title>Lumen Engine Reference Benchmark</title>
<style>
  html, body {
    margin: 0;
    padding: 0;
    background-color: #f1f5f9;
    color: #0f172a;
    font-size: 14px;
    line-height: 20px;
  }
  .site-header {
    display: flex;
    flex-direction: row;
    justify-content: space-between;
    align-items: center;
    padding: 12px 20px;
    background-color: #0f172a;
    color: #f8fafc;
    border-bottom: 2px solid #1e293b;
  }
  .brand-group {
    display: flex;
    flex-direction: row;
    align-items: center;
    gap: 10px;
  }
  .brand-mark {
    width: 24px;
    height: 24px;
    border-radius: 6px;
    background-color: #38bdf8;
  }
  .brand-title {
    font-size: 18px;
    font-weight: 700;
    color: #f8fafc;
  }
  .main-nav {
    display: flex;
    flex-direction: row;
    align-items: center;
    gap: 12px;
  }
  .nav-link {
    padding: 4px 10px;
    border-radius: 6px;
    background-color: #1e293b;
    color: #e2e8f0;
    font-size: 12px;
  }
  .nav-link-active {
    background-color: #0284c7;
    color: #ffffff;
    font-weight: 700;
  }
  .hero-banner {
    margin: 12px 20px;
    padding: 14px 18px;
    border-radius: 10px;
    border: 1px solid #cbd5e1;
    background-color: #ffffff;
  }
  .hero-heading {
    margin: 0 0 6px 0;
    font-size: 20px;
    font-weight: 700;
    color: #0f172a;
  }
  .hero-copy {
    margin: 0;
    font-size: 13px;
    line-height: 19px;
    color: #475569;
  }
  .card-grid {
    display: flex;
    flex-direction: row;
    flex-wrap: wrap;
    gap: 12px;
    padding: 0 20px 16px 20px;
  }
  .card {
    box-sizing: border-box;
    width: 244px;
    padding: 12px;
    border-radius: 8px;
    border: 1px solid #cbd5e1;
    background-color: #ffffff;
  }
  .card-muted {
    opacity: 0.88;
  }
  .card-head {
    display: flex;
    flex-direction: row;
    justify-content: space-between;
    align-items: center;
    margin-bottom: 6px;
  }
  .badge {
    padding: 2px 8px;
    border-radius: 4px;
    background-color: #dbeafe;
    color: #1d4ed8;
    font-size: 11px;
    font-weight: 700;
  }
  .code-pill {
    font-size: 11px;
    color: #64748b;
  }
  .card-title {
    margin: 0 0 4px 0;
    font-size: 15px;
    font-weight: 700;
    color: #0f172a;
  }
  .card-body {
    margin: 0 0 8px 0;
    font-size: 12px;
    line-height: 17px;
    color: #475569;
  }
  .card-foot {
    display: flex;
    flex-direction: row;
    justify-content: space-between;
    font-size: 11px;
    color: #64748b;
    opacity: 0.85;
  }
  .site-footer {
    padding: 12px 20px;
    background-color: #e2e8f0;
    color: #334155;
    font-size: 12px;
    text-align: center;
    opacity: 0.92;
  }
</style>
</head>
<body>
  <header class="site-header">
    <div class="brand-group">
      <div class="brand-mark"></div>
      <div class="brand-title">Lumen Renderer</div>
    </div>
    <nav class="main-nav">
      <span class="nav-link nav-link-active">Overview</span>
      <span class="nav-link">Layout</span>
      <span class="nav-link">Cascade</span>
      <span class="nav-link">Raster</span>
      <span class="nav-link">Security</span>
    </nav>
  </header>
  <section class="hero-banner">
    <h1 class="hero-heading">Deterministic Safe Web Rendering Pipeline</h1>
    <p class="hero-copy">
      Measuring bounded DOM construction, CSS cascade, glyph shaping, flexbox wrapping,
      rounded borders, alpha blending, and PNG encoding across repeated frames.
    </p>
  </section>
  <main class="card-grid">
"#,
    );

    const MODULES: [(&str, &str, &str); 6] = [
        (
            "DOM",
            "Arena Node Storage",
            "Contiguous u32-indexed DOM nodes prevent recursive drop stack overflow.",
        ),
        (
            "CSS",
            "Cascade Resolution",
            "Specificity rules, inheritance chains, and shorthands compute styles.",
        ),
        (
            "FONT",
            "TrueType Metrics",
            "Bounds-checked SFNT tables provide glyph advances and coverage masks.",
        ),
        (
            "LAYOUT",
            "Flexbox Geometry",
            "Block flow, margin collapsing, and flex-wrap lines compute exact boxes.",
        ),
        (
            "IPC",
            "Framed Transport",
            "Length-prefixed LIPC envelopes isolate host rendering from content.",
        ),
        (
            "RASTER",
            "RGBA8 Compositor",
            "Clip stacks, rounded corners, opacity layers, and PNG stay deterministic.",
        ),
    ];

    for idx in 0..54usize {
        let (badge, title, desc) = MODULES[idx % MODULES.len()];
        let muted = if idx.is_multiple_of(4) {
            " card-muted"
        } else {
            ""
        };
        let _ = writeln!(
            html,
            "    <article class=\"card{muted}\" id=\"module-{idx:02}\" \
             data-subsystem=\"{badge}\" data-slot=\"{idx}\">\
             <div class=\"card-head\"><span class=\"badge\">{badge}</span>\
             <span class=\"code-pill\">MOD-{idx:02}</span></div>\
             <h3 class=\"card-title\">{title} #{idx:02}</h3>\
             <p class=\"card-body\">{desc} Iteration check confirms bounded execution \
             under strict resource limits.</p>\
             <div class=\"card-foot\"><span>Tier: Safe</span><span>Budget: Enforced</span></div>\
             </article>"
        );
    }

    html.push_str(
        r#"  </main>
  <footer class="site-footer">
    Lumen Engine Milestone 1 Benchmark Fixture — Pure Rust, Zero Unsafe, Deterministic Output
  </footer>
</body>
</html>
"#,
    );
    html
}

#[cfg(target_os = "linux")]
fn read_rss_summary() -> String {
    let Ok(status) = fs::read_to_string("/proc/self/status") else {
        return "unavailable".to_string();
    };
    let mut vm_rss = None;
    let mut vm_hwm = None;
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:") {
            vm_rss = parse_proc_kib(rest);
        } else if let Some(rest) = line.strip_prefix("VmHWM:") {
            vm_hwm = parse_proc_kib(rest);
        }
    }
    match (vm_rss, vm_hwm) {
        (Some(rss), Some(hwm)) => format!(
            "{:.2} MiB (peak {:.2} MiB)",
            rss as f64 / 1024.0,
            hwm as f64 / 1024.0
        ),
        (Some(rss), None) => format!("{:.2} MiB", rss as f64 / 1024.0),
        _ => "unavailable".to_string(),
    }
}

#[cfg(target_os = "linux")]
fn parse_proc_kib(raw: &str) -> Option<u64> {
    raw.split_whitespace().next()?.parse::<u64>().ok()
}

#[cfg(not(target_os = "linux"))]
fn read_rss_summary() -> String {
    "N/A (std-only build on this OS)".to_string()
}

fn print_help() {
    println!(
        "lumen-cli {VERSION} — Lumen rendering, window viewer & benchmark tool

USAGE:
  lumen-cli render <input.html|url> <output.png> [--width <W>] [--height <H>] [--settle <MS>] [--report-memory]
  lumen-cli open <input.html|url> [--width <W>] [--height <H>]
  lumen-cli bench [--iterations <N>] [--width <W>] [--height <H>]
  lumen-cli wpt [--suite <dir>] [--output-json <path>] [--output-md <path>] [--strict]
  lumen-cli worker
  lumen-cli --help | -h
  lumen-cli --version | -V"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vec_args(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn parses_render_and_bench_cli_arguments() {
        let render_args = vec_args(&["render", "in.html", "out.png", "--width", "1024"]);
        let render_cmd = parse_cli_args(&render_args).expect("valid render args");
        assert_eq!(
            render_cmd,
            CliCommand::Render {
                input: "in.html".to_string(),
                output: "out.png".to_string(),
                width: 1024,
                height: 600,
                settle_ms: 0,
                report_memory: false,
            }
        );

        let bench_args = vec_args(&["bench", "--iterations=10", "--height", "480"]);
        let bench_cmd = parse_cli_args(&bench_args).expect("valid bench args");
        assert_eq!(
            bench_cmd,
            CliCommand::Bench {
                iterations: 10,
                width: 800,
                height: 480,
            }
        );

        assert_eq!(parse_cli_args(&vec_args(&["--help"])), Ok(CliCommand::Help));
        let ver_args = vec_args(&["--version"]);
        assert_eq!(parse_cli_args(&ver_args), Ok(CliCommand::Version));
        assert!(parse_cli_args(&vec_args(&["render", "only_one.html"])).is_err());
        let settled = vec_args(&["render", "https://a.test/", "o.png", "--settle", "500"]);
        assert!(matches!(
            parse_cli_args(&settled),
            Ok(CliCommand::Render { settle_ms: 500, .. })
        ));
        assert!(parse_cli_args(&vec_args(&["bench", "--iterations", "0"])).is_err());
        let bad_w = vec_args(&["render", "a.html", "b.png", "--width", "0"]);
        assert!(parse_cli_args(&bad_w).is_err());

        let open_args = vec_args(&["open", "index.html", "--width=1024", "--height", "720"]);
        assert_eq!(
            parse_cli_args(&open_args),
            Ok(CliCommand::Open {
                input: "index.html".to_string(),
                width: 1024,
                height: 720,
            })
        );
        assert!(parse_cli_args(&vec_args(&["open"])).is_err());
        assert!(parse_cli_args(&vec_args(&["open", "a.html", "--unknown"])).is_err());

        assert!(looks_like_url("https://example.com/a.html"));
        assert!(looks_like_url("http://127.0.0.1:8080/"));
        assert!(looks_like_url("HTTP://localhost/index.html"));
        assert!(looks_like_url("file:///tmp/a.html"));
        assert!(!looks_like_url("tests/reftests/01_box_model.html"));
        assert!(!looks_like_url(r"C:\webmotor\index.html"));

        let wpt_args = vec_args(&[
            "wpt",
            "--suite",
            "tests/wpt/suites",
            "--output-json=tests/wpt/dashboard.json",
            "--output-md",
            "tests/wpt/dashboard.md",
            "--strict",
        ]);
        assert_eq!(
            parse_cli_args(&wpt_args),
            Ok(CliCommand::Wpt {
                suite_dir: "tests/wpt/suites".to_string(),
                output_json: Some("tests/wpt/dashboard.json".to_string()),
                output_md: Some("tests/wpt/dashboard.md".to_string()),
                strict: true,
            })
        );
        assert!(parse_cli_args(&vec_args(&["wpt", "--output-json"])).is_err());
        assert_eq!(
            parse_cli_args(&vec_args(&["worker"])),
            Ok(CliCommand::Worker)
        );
        assert!(parse_cli_args(&vec_args(&["worker", "--bad"])).is_err());
    }

    #[test]
    fn benchmark_html_meets_target_size_and_renders_cleanly() {
        let _log_scope = ScopedThreadLogDir::new_temp("cli_bench_fixture");
        let html = build_benchmark_html();
        assert!((20_000..=50_000).contains(&html.len()));

        let out = render_html_to_png(&html, &RenderOptions::default()).expect("bench fixture");
        assert!(out.warnings.is_empty());
        assert!(!out.png_data.is_empty());
    }

    #[test]
    fn a_uniform_image_is_noted_as_a_possible_blank_page() {
        let mut pixels = [250u8, 251, 252, 255].repeat(16);
        let note = blank_page_note(2000, 1092, &pixels).expect("uniform image");
        assert!(note.contains("possible blank page"), "{note}");
        pixels[20] = 0;
        assert_eq!(blank_page_note(2000, 1092, &pixels), None);
        assert_eq!(blank_page_note(2000, 1092, &[]), None);
        let few = blank_page_note(200, 3, &pixels).expect("few boxes");
        assert!(few.contains("only 3 layout boxes"), "{few}");
    }

    #[test]
    fn blank_frame_log_distinguishes_empty_and_transparent_display_lists() {
        let logs = ScopedThreadLogDir::new_temp("blank_frame");
        let mut display = render_html_to_png("<body></body>", &RenderOptions::default())
            .unwrap()
            .display_list;
        display.items.clear();
        let empty = report_blank_frame("possible blank page", &display, &Default::default());
        assert!(empty.message.contains("0 display items"));
        assert!(!empty.message.contains("try blocks"));
        display
            .items
            .push(lumen_display::DisplayItem::PushOpacity { opacity: 0.0 });
        display.items.push(lumen_display::DisplayItem::PopOpacity);
        let guarded = std::collections::BTreeMap::from([("SCRIPT_TYPE_IN_TRY", 27)]);
        let transparent = report_blank_frame("possible blank page", &display, &guarded);
        assert!(transparent.message.contains("1 zero-opacity"));
        assert!(transparent.message.contains("SCRIPT_TYPE_IN_TRY=27"));
        let log = fs::read_to_string(logs.path().join("low.jsonl")).unwrap();
        assert_eq!(log.matches("CLI_POSSIBLE_BLANK_FRAME").count(), 2);
        assert_eq!(log.matches("SCRIPT_TYPE_IN_TRY=27").count(), 1);
    }

    #[test]
    fn settled_renders_report_the_whole_elapsed_time() {
        let mut metrics = lumen_engine::RenderMetrics {
            elapsed_micros: 1_800,
            ..Default::default()
        };
        report_settled_time(&mut metrics, Duration::from_millis(2_500));
        assert_eq!(metrics.elapsed_micros, 2_500_000);
    }

    #[test]
    fn window_borrows_the_loaded_frame_and_reports_missing_output() {
        let logs = ScopedThreadLogDir::new_temp("cli_window_frame");
        let mut session = NavigatorSession::new(RenderOptions::default());
        assert!(initial_window_output(&session).is_err());
        let log = fs::read_to_string(logs.path().join("high.jsonl")).unwrap();
        assert!(log.contains("CLI_MISSING_INITIAL_FRAME"));
        let pixels = session
            .load_html_with_images("<p>page</p>", std::collections::HashMap::new())
            .unwrap()
            .framebuffer
            .pixels
            .as_ptr();
        let initial = initial_window_output(&session).unwrap();
        assert_eq!(initial.framebuffer.pixels.as_ptr(), pixels);
    }

    #[test]
    fn settling_finishes_the_entrance_animation_of_inserted_content() {
        let _log_scope = ScopedThreadLogDir::new_temp("cli_settle_entrance");
        let mut session = NavigatorSession::new(RenderOptions {
            width: 40,
            height: 40,
            ..RenderOptions::default()
        });
        session
            .load_html_with_images(
                "<style>body{margin:0}@keyframes show{0%{opacity:0}100%{opacity:1}}\
                 .in{width:40px;height:40px;background:#f00;animation:show .2s forwards}</style>\
                 <script>setTimeout(() => { const e = document.createElement('div');\
                 e.className = 'in'; document.body.appendChild(e); }, 100);</script>",
                std::collections::HashMap::new(),
            )
            .expect("page");
        let mut warnings = Vec::new();
        settle_with_frames(&mut session, 1500, &mut warnings);
        assert!(warnings.is_empty(), "{warnings:?}");
        let pixels = &session.last_output().expect("output").framebuffer.pixels;
        assert_eq!(&pixels[..4], &[255, 0, 0, 255]);
    }

    #[test]
    fn merge_captured_errors_adds_unseen_medium_and_deduplicates_context() {
        let mut warnings = vec![LumenError::new(
            ErrorTier::Medium,
            Subsystem::Image,
            "IMAGE_UNSUPPORTED_FORMAT",
            "unsupported image format (image https://example.com/a.png)",
        )];
        let captured = vec![
            LumenError::new(
                ErrorTier::Medium,
                Subsystem::Image,
                "IMAGE_UNSUPPORTED_FORMAT",
                "unsupported image format",
            ),
            LumenError::new(
                ErrorTier::Medium,
                Subsystem::Script,
                "CONSOLE_ERROR",
                "ReferenceError: boom",
            ),
        ];
        merge_captured_errors(&mut warnings, captured);
        assert_eq!(warnings.len(), 2, "{warnings:?}");
        assert_eq!(warnings[1].code, "CONSOLE_ERROR");
    }
}
