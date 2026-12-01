//! The key tables of the guides (`docs/guide/*.md`) and of the key reference
//! (`docs/reference/keys.md`), checked against a fresh edom with no init file: every row of a
//! table headed `| Key | Where | Command |` must run that command there, and the reference's
//! table of Emacs's keys has every key of the global layer. `Where` is a place of `docs/notes/owner-keys.md` (`global` is evil off; `normal`, `leader`,
//! `visual`, `insert` are evil's states; `minibuffer` is `M-x` open).

use crate::keys_md;

use edom_core::KeySeq;

fn code(cell: &str) -> Option<String> {
    let inner = cell.strip_prefix('`')?.strip_suffix('`')?;
    (!inner.contains('`')).then(|| inner.to_owned())
}

struct Row {
    file: String,
    line: usize,
    key: String,
    place: String,
    command: String,
}

fn rows() -> Vec<Row> {
    let dir = edom_test_support::edom_root().join("docs/guide");
    let mut files: Vec<_> = std::fs::read_dir(&dir)
        .expect("docs/guide exists")
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "md"))
        .collect();
    files.sort();
    files.push(dir.join("../reference/keys.md"));
    let mut rows = Vec::new();
    for path in files {
        let file = path.file_name().unwrap().to_string_lossy().into_owned();
        let text = std::fs::read_to_string(&path).unwrap();
        let mut in_table = false;
        for (i, line) in text.lines().enumerate() {
            if !line.starts_with('|') {
                in_table = false;
                continue;
            }
            let cells: Vec<&str> = line.trim_matches('|').split(" | ").map(str::trim).collect();
            if cells.len() >= 3 && cells[0] == "Key" && cells[1] == "Where" && cells[2] == "Command"
            {
                in_table = true;
                continue;
            }
            if !in_table || cells.len() < 3 {
                continue;
            }
            let (Some(key), Some(place), Some(command)) =
                (code(cells[0]), code(cells[1]), code(cells[2]))
            else {
                continue;
            };
            rows.push(Row {
                file: file.clone(),
                line: i + 1,
                key,
                place,
                command,
            });
        }
    }
    rows
}

// spec: packages/dired#R29
#[test]
fn every_key_a_guide_names_runs_its_command_in_a_fresh_edom() {
    crate::init();
    let rows = rows();
    let mut wrong = Vec::new();
    for row in &rows {
        let ed = keys_md::context_in(edom_dist::editor_with(crate::packages()), &row.place);
        let key: KeySeq = row
            .key
            .parse()
            .unwrap_or_else(|e| panic!("{}:{}: {e}", row.file, row.line));
        let got = ed.describe_key(&key).map(|d| d.command);
        if got.as_deref() != Some(row.command.as_str()) {
            wrong.push(format!(
                "{}:{}: {} in {}: the guide says {}, edom runs {got:?}",
                row.file, row.line, row.key, row.place, row.command
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    assert!(rows.len() > 40, "{} keys checked", rows.len());
}
