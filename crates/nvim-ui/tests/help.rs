//! The help files: every bundled plugin's command has a `*:Name*` tag in
//! `doc/neovim-gpui-plugins.txt`, and `:helptags` builds them all without
//! duplicates, with every `|link|` going somewhere.

use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn lua_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            lua_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "lua") {
            out.push(path);
        }
    }
}

/// The commands the bundled plugins make: the string literal each passes to
/// `nvim_create_user_command(` or to a shared helper that makes a panel's
/// command, `require("gpui.panel_command")(`. A name that isn't a literal
/// is a helper passing its argument on, and is skipped; comments are too.
fn bundled_commands() -> Vec<String> {
    const CALLS: [&str; 2] = [
        "nvim_create_user_command(",
        "require(\"gpui.panel_command\")(",
    ];
    let mut files = Vec::new();
    lua_files(&root().join("lua/gpui"), &mut files);
    let mut names = Vec::new();
    for file in files {
        let text = std::fs::read_to_string(&file).unwrap();
        for line in text.lines().filter(|l| !l.trim_start().starts_with("--")) {
            for call in CALLS {
                for (at, _) in line.match_indices(call) {
                    let rest = line[at + call.len()..].trim_start();
                    if let Some((name, _)) = rest.strip_prefix('"').and_then(|r| r.split_once('"'))
                    {
                        names.push(name.to_string());
                    }
                }
            }
        }
    }
    names.sort();
    names.dedup();
    names
}

#[test]
fn every_bundled_command_has_a_help_tag() {
    let names = bundled_commands();
    assert!(names.len() >= 14, "found only {names:?}");
    let help = std::fs::read_to_string(root().join("doc/neovim-gpui-plugins.txt")).unwrap();
    let missing: Vec<_> = names
        .iter()
        .filter(|n| !help.contains(&format!("*:{n}*")))
        .collect();
    assert!(
        missing.is_empty(),
        "no *:Name* tag in doc/neovim-gpui-plugins.txt for {missing:?}"
    );
}

/// `:helptags` on a copy of `doc/` (so no `tags` file lands in the tree),
/// then `:help` for each command and each link in the files.
#[test]
fn the_help_tags_build_and_resolve() {
    let dir = std::env::temp_dir().join(format!("nvim-gpui-help-{}", std::process::id()));
    let doc = dir.join("doc");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&doc).unwrap();
    for entry in std::fs::read_dir(root().join("doc")).unwrap().flatten() {
        let path = entry.path();
        if path.extension().is_some_and(|e| e == "txt") {
            std::fs::copy(&path, doc.join(path.file_name().unwrap())).unwrap();
        }
    }
    let commands = bundled_commands()
        .iter()
        .map(|n| format!("{n:?}"))
        .collect::<Vec<_>>()
        .join(", ");
    let script = format!(
        r#"
local doc = {doc:?}
local failed = {{}}
local ok, err = pcall(vim.cmd.helptags, vim.fn.fnameescape(doc))
if not ok then
  failed[#failed + 1] = "helptags: " .. tostring(err)
end
local function check(tag, file)
  local ok, err = pcall(vim.cmd.help, tag)
  if not ok then
    failed[#failed + 1] = tag .. ": " .. tostring(err)
  elseif file and vim.fn.expand("%:t") ~= file then
    failed[#failed + 1] = tag .. " opened " .. vim.fn.expand("%:t")
  end
  pcall(vim.cmd.helpclose)
end
for _, name in ipairs({{ {commands} }}) do
  check(":" .. name, "neovim-gpui-plugins.txt")
end
-- Links as CTRL-] follows them: by exact name in a tags file (`:help`
-- rewrites some, such as CTRL-W).
local tags = {{}}
for _, file in ipairs(vim.api.nvim_get_runtime_file("doc/tags", true)) do
  for _, line in ipairs(vim.fn.readfile(file)) do
    tags[line:match("^[^\t]+")] = true
  end
end
for _, file in ipairs(vim.fn.glob(doc .. "/*.txt", false, true)) do
  for _, line in ipairs(vim.fn.readfile(file)) do
    -- Not alternatives in a synopsis, such as toggle|open|close.
    for before, tag in (" " .. line):gmatch("(.)|([^|%s]+)|") do
      if not before:match("[%w|]") and not tags[tag] then
        failed[#failed + 1] = vim.fs.basename(file) .. ": no tag for |" .. tag .. "|"
      end
    end
  end
end
if #failed > 0 then
  io.stderr:write(table.concat(failed, "\n") .. "\n")
  vim.cmd("cquit 1")
end
vim.cmd("qall!")
"#
    );
    let script_path = dir.join("check.lua");
    std::fs::write(&script_path, script).unwrap();
    let out = match std::process::Command::new("nvim")
        .args(["--headless", "--clean", "--cmd"])
        .arg(format!("set rtp^={}", dir.display()))
        .arg("-c")
        .arg(format!("luafile {}", script_path.display()))
        .output()
    {
        Ok(out) => out,
        Err(err) => {
            eprintln!("skipping: {err}");
            return;
        }
    };
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        out.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}
