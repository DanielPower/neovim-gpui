-- shot: crop=right docks=right
-- plugins/README.md: the git explorer, in a scratch repository with a
-- staged change, changes and some history.
vim.opt.rtp:append(vim.fn.getcwd())
require("gpui.git_explorer").setup()
shot_layout({ right = { "git-explorer" } })
local dir = vim.fn.tempname()
vim.fn.mkdir(dir .. "/src", "p")
local function git(...)
  vim.system({ "git", "-C", dir, "-c", "user.name=Doc", "-c", "user.email=doc@example.com", ... }):wait()
end
local function write(path, lines)
  vim.fn.writefile(lines, dir .. "/" .. path)
end
git("init", "-q", "-b", "main")
write("README.md", { "# Ledger" })
write("src/main.rs", { "fn main() {", "    ledger::run();", "}" })
write("src/ledger.rs", { "pub fn run() {}" })
write("Cargo.toml", { "[package]", 'name = "ledger"' })
git("add", ".")
git("commit", "-q", "-m", "Start the ledger")
write("src/main.rs", { "fn main() {", "    let args = std::env::args();", "    ledger::run(args);", "}" })
git("commit", "-q", "-am", "Pass the arguments through")
write("src/main.rs", { "fn main() {", "    let args = std::env::args().skip(1);", "    ledger::run(args);", "}" })
git("commit", "-q", "-am", "Skip the program name")
write("src/ledger.rs", { "pub fn run(args: impl Iterator<Item = String>) {}" })
write("src/report.rs", { "pub fn print() {}" })
git("add", "src/report.rs")
write("src/main.rs", { "fn main() {", "    let args = std::env::args().skip(1);", "    ledger::run(args);", "    report::print();", "}" })
write("notes.txt", { "todo" })
vim.cmd.cd(dir)
function _G.after_show()
  vim.cmd.edit("src/main.rs")
end
