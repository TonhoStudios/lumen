//! Local probes, ignored by default (see `docs/en/contributing/debugging-pages.md`):
//! `LUMEN_PARSE_PROBE` parses every `.js` file under a directory and prints the first syntax
//! error of each with context; `LUMEN_EVAL_PROBE` runs a script in an empty document.
use lumen_limits::ResourceLimits;

#[test]
#[ignore = "local probe"]
fn probe_parse_dir() {
    let Ok(dir) = std::env::var("LUMEN_PARSE_PROBE") else {
        return;
    };
    let handle = std::thread::Builder::new()
        .stack_size(512 * 1024 * 1024)
        .spawn(move || {
            let limits = ResourceLimits::browsing();
            let mut files = Vec::new();
            let mut stack = vec![std::path::PathBuf::from(dir)];
            while let Some(path) = stack.pop() {
                for entry in std::fs::read_dir(&path).unwrap().flatten() {
                    let p = entry.path();
                    if p.is_dir() {
                        stack.push(p);
                    } else if p.extension().is_some_and(|e| e == "js") {
                        files.push(p);
                    }
                }
            }
            files.sort();
            let (mut ok, mut bad) = (0, 0);
            for file in files {
                let Ok(source) = std::fs::read_to_string(&file) else {
                    continue;
                };
                let result = crate::lexer::tokenize(&source, &limits)
                    .and_then(|tokens| crate::parser::parse_program(&tokens, &limits));
                match result {
                    Ok(_) => ok += 1,
                    Err(err) => {
                        bad += 1;
                        let msg = err.message.to_string();
                        let offset = msg
                            .rsplit(|c: char| !c.is_ascii_digit())
                            .find(|s| !s.is_empty())
                            .and_then(|s| s.parse::<usize>().ok())
                            .unwrap_or(0)
                            .min(source.len());
                        let mut start = offset.saturating_sub(80);
                        while !source.is_char_boundary(start) {
                            start -= 1;
                        }
                        let mut end = (offset + 60).min(source.len());
                        while !source.is_char_boundary(end) {
                            end += 1;
                        }
                        println!(
                            "FAIL {} :: {}\n   >>> {} <<<HERE>>> {}",
                            file.display(),
                            msg,
                            source[start..offset].replace('\n', " "),
                            source[offset..end].replace('\n', " ")
                        );
                    }
                }
            }
            println!("parsed ok={ok} failed={bad}");
        })
        .unwrap();
    handle.join().unwrap();
}

#[test]
#[ignore = "local probe"]
fn probe_eval() {
    let Ok(src) = std::env::var("LUMEN_EVAL_PROBE") else {
        return;
    };
    let limits = ResourceLimits::strict_for_tests();
    let mut doc = lumen_dom::Document::new(limits);
    let mut ctx = crate::ScriptContext::new(limits);
    println!("RESULT {:?}", ctx.eval_script(&mut doc, &src));
    for line in ctx.console_logs() {
        println!("CONSOLE {line}");
    }
}
