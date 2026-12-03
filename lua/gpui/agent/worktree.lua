-- Git worktrees for agent threads: a thread can work on its own branch in
-- its own checkout, under `.worktrees/` in the repository (kept out of the
-- main checkout's searches through .git/info/exclude), and its work comes
-- back with a plain merge.

local M = {}

local function git(args, cwd)
  local ok, res = pcall(function()
    return vim.system(vim.list_extend({ "git" }, args), { cwd = cwd, text = true }):wait()
  end)
  if not ok then
    return false, "", tostring(res)
  end
  return res.code == 0, vim.trim(res.stdout or ""), vim.trim(res.stderr or "")
end

M._git = git

local function norm(path)
  return vim.fs.normalize(vim.fn.fnamemodify(path, ":p")):gsub("/$", "")
end

--- What git says about `dir`: `{ top, main, common, branch, sub }`, where
--- `top` is the checkout `dir` is in, `main` the repository's main
--- checkout, `sub` the path of `dir` inside its checkout. Nil outside git.
function M.info(dir)
  dir = norm(dir)
  if vim.fn.isdirectory(dir) == 0 then
    return nil
  end
  local ok, out = git({ "rev-parse", "--show-toplevel", "--path-format=absolute", "--git-common-dir" }, dir)
  if not ok then
    return nil
  end
  local top, common = unpack(vim.split(out, "\n", { plain = true }))
  if not top or not common or top == "" then
    return nil
  end
  top, common = norm(top), norm(common)
  local main = common:match("^(.*)/%.git$") or top
  local _, branch = git({ "symbolic-ref", "--quiet", "--short", "HEAD" }, dir)
  local sub = ""
  if dir ~= top and vim.startswith(dir, top .. "/") then
    sub = dir:sub(#top + 2)
  end
  return { top = top, main = main, common = common, branch = branch ~= "" and branch or nil, sub = sub }
end

--- A branch name made from free text.
function M.slug(text)
  local s = (text or ""):lower():gsub("[^%w%-_/]+", "-"):gsub("%-+", "-"):gsub("^[-/]+", ""):gsub("[-/]+$", "")
  return s:sub(1, 40)
end

--- Does the checkout have changes that aren't committed?
function M.dirty(path)
  local ok, out = git({ "status", "--porcelain" }, path)
  return ok and out ~= ""
end

local function branch_exists(root, branch)
  return (git({ "rev-parse", "--verify", "--quiet", "refs/heads/" .. branch }, root))
end

-- Keep `.worktrees/` out of the main checkout's git status and searches.
local function exclude(common, name)
  local path = common .. "/info/exclude"
  local line = "/" .. name .. "/"
  for _, l in ipairs(vim.fn.filereadable(path) == 1 and vim.fn.readfile(path) or {}) do
    if vim.trim(l) == line then
      return
    end
  end
  vim.fn.mkdir(common .. "/info", "p")
  local f = io.open(path, "a")
  if f then
    f:write(line .. "\n")
    f:close()
  end
end

--- Make a worktree for a thread. `opts`: dir (where the user is), branch,
--- base (default: the current branch), carry (bring uncommitted changes),
--- folder (default ".worktrees"). Returns `{ path, branch, base, root, cwd }`,
--- or nil and why not.
function M.create(opts)
  local info = M.info(opts.dir)
  if not info then
    return nil, "Not in a git repository"
  end
  local branch = opts.branch
  if not branch or branch == "" then
    return nil, "No branch name"
  end
  local ok_name = git({ "check-ref-format", "--branch", branch }, info.main)
  if not ok_name then
    return nil, ("%q isn't a valid branch name"):format(branch)
  end
  local folder = opts.folder or ".worktrees"
  local path = info.main .. "/" .. folder .. "/" .. branch:gsub("/", "-")
  if vim.uv.fs_stat(path) then
    return nil, path .. " already exists"
  end
  local base = opts.base or info.branch
  if not base then
    local _, sha = git({ "rev-parse", "HEAD" }, info.top)
    base = sha
  end
  exclude(info.common, folder)
  local args
  if branch_exists(info.main, branch) then
    args = { "worktree", "add", path, branch }
  else
    args = { "worktree", "add", "-b", branch, path, base }
  end
  local ok, _, err = git(args, info.main)
  if not ok then
    return nil, err ~= "" and err or "git worktree add failed"
  end
  local wt = { path = path, branch = branch, base = base, root = info.main }
  if opts.carry then
    -- A stash commit of the user's changes, applied in the worktree; their
    -- own checkout is left as it is. (Untracked files don't come along.)
    local _, sha = git({ "stash", "create" }, info.top)
    if sha ~= "" then
      local applied, _, aerr = git({ "stash", "apply", sha }, path)
      if not applied then
        wt.carry_error = aerr
      end
    end
  end
  wt.cwd = info.sub ~= "" and (path .. "/" .. info.sub) or path
  if vim.fn.isdirectory(wt.cwd) == 0 then
    wt.cwd = path
  end
  return wt
end

--- Run the configured setup in a new worktree: copy files the checkout
--- doesn't track (`copy`, paths or globs relative to the main checkout),
--- then run `run` (a shell command) there. `done(ok, output)`.
function M.setup(wt, setup, done)
  setup = setup or {}
  local log = {}
  for _, pattern in ipairs(setup.copy or {}) do
    for _, src in ipairs(vim.fn.glob(wt.root .. "/" .. pattern, false, true)) do
      local rel = src:sub(#wt.root + 2)
      local dst = wt.path .. "/" .. rel
      if not vim.uv.fs_stat(dst) then
        vim.fn.mkdir(vim.fn.fnamemodify(dst, ":h"), "p")
        if vim.fn.isdirectory(src) == 1 then
          vim.system({ "cp", "-R", src, dst }):wait()
        else
          vim.uv.fs_copyfile(src, dst)
        end
        table.insert(log, "Copied " .. rel)
      end
    end
  end
  if not setup.run or setup.run == "" then
    return done(true, table.concat(log, "\n"))
  end
  table.insert(log, "$ " .. setup.run)
  -- With gui.run: `npm install` can take minutes, so it shows as progress
  -- the user can cancel, and stopping it stops everything it started.
  local out = {}
  require("neovim_gpui").run(setup.run, {
    cwd = wt.path,
    env = { NEOVIM_GPUI_WORKTREE = wt.path, NEOVIM_GPUI_MAIN_CHECKOUT = wt.root },
    on_output = function(text)
      out[#out + 1] = text
    end,
    task = { title = "Worktree setup", text = setup.run, source = "gpui.agent", notify = false },
    on_exit = function(res)
      local text = vim.trim(require("neovim_gpui").strip_ansi(table.concat(out)))
      if text ~= "" then
        table.insert(log, text)
      end
      if res.error then
        table.insert(log, res.error)
      elseif res.stopped then
        table.insert(log, "Stopped")
      elseif res.code ~= 0 then
        table.insert(log, "Exited " .. res.code)
      end
      done(res.code == 0 and not res.stopped, table.concat(log, "\n"))
    end,
  })
end

--- What the thread's branch changed since it left its base: files it
--- committed and files it hasn't committed yet, as `{ status, path }`.
function M.changes(wt)
  if vim.fn.isdirectory(wt.path) == 0 then
    return nil
  end
  local out = { committed = {}, uncommitted = {} }
  local ok, base = git({ "merge-base", wt.base, "HEAD" }, wt.path)
  if ok and base ~= "" then
    local dok, diff = git({ "diff", "--name-status", base, "HEAD" }, wt.path)
    if dok then
      for _, l in ipairs(vim.split(diff, "\n", { trimempty = true })) do
        local st, path = l:match("^(%S+)%s+(.*)$")
        if st then
          table.insert(out.committed, { status = st:sub(1, 1), path = path })
        end
      end
    end
  end
  local sok, status = git({ "status", "--porcelain", "--untracked-files=all" }, wt.path)
  if sok then
    for _, l in ipairs(vim.split(status, "\n", { trimempty = true })) do
      local st, path = l:sub(1, 2), l:sub(4)
      table.insert(out.uncommitted, { status = vim.trim(st):sub(1, 1), path = path })
    end
  end
  return out
end

--- The diff of everything the thread changed, committed or not, against
--- where it started.
function M.diff(wt)
  local _, base = git({ "merge-base", wt.base, "HEAD" }, wt.path)
  local _, out = git({ "diff", base ~= "" and base or wt.base }, wt.path)
  local parts = { out }
  -- New files git doesn't know about yet.
  local _, untracked = git({ "ls-files", "--others", "--exclude-standard" }, wt.path)
  for _, f in ipairs(vim.split(untracked, "\n", { trimempty = true })) do
    -- --no-index exits 1 when the files differ, which they always do here.
    local res = vim.system({ "git", "diff", "--no-index", "--", "/dev/null", f }, { cwd = wt.path, text = true }):wait()
    table.insert(parts, vim.trim(res.stdout or ""))
  end
  return vim.trim(table.concat(parts, "\n"))
end

function M.commit(wt, message)
  local ok, _, err = git({ "add", "--all" }, wt.path)
  if ok then
    ok, _, err = git({ "commit", "--quiet", "-m", message }, wt.path)
  end
  return ok, err
end

--- Merge the thread's branch into its base, in the main checkout. Refuses
--- when that would surprise: uncommitted work in the worktree, the main
--- checkout on another branch, or uncommitted changes there. On a conflict
--- the merge is left for the user to finish, as git does.
function M.merge(wt)
  if M.dirty(wt.path) then
    return false, "The worktree has uncommitted changes. Commit them first."
  end
  local info = M.info(wt.root)
  if not info then
    return false, "The main checkout is gone"
  end
  if info.branch ~= wt.base then
    return false, ("The main checkout is on %s, not %s. Switch it to %s to merge."):format(
      info.branch or "a detached HEAD", wt.base, wt.base)
  end
  if M.dirty(wt.root) then
    return false, "The main checkout has uncommitted changes. Commit or stash them first."
  end
  local ok, out, err = git({ "merge", "--no-edit", wt.branch }, wt.root)
  if not ok then
    return false, "The merge stopped: " .. (err ~= "" and err or out)
      .. "\nFinish it in the main checkout (resolve the conflicts, then commit), or run git merge --abort."
  end
  return true, out
end

--- Is the branch merged into its base?
function M.merged(wt)
  local ok = git({ "merge-base", "--is-ancestor", wt.branch, wt.base }, wt.root)
  return ok
end

--- Take the worktree off disk (the branch stays).
function M.remove(wt, force)
  if vim.fn.isdirectory(wt.path) == 0 then
    git({ "worktree", "prune" }, wt.root)
    return true
  end
  local args = { "worktree", "remove", wt.path }
  if force then
    table.insert(args, 3, "--force")
  end
  local ok, _, err = git(args, wt.root)
  return ok, err
end

--- Put a removed worktree back at its old path, from its branch.
function M.restore(wt)
  if vim.fn.isdirectory(wt.path) == 1 then
    return true
  end
  git({ "worktree", "prune" }, wt.root)
  local ok, _, err = git({ "worktree", "add", wt.path, wt.branch }, wt.root)
  return ok, err
end

function M.delete_branch(wt, force)
  local ok, _, err = git({ "branch", force and "-D" or "-d", wt.branch }, wt.root)
  return ok, err
end

return M
