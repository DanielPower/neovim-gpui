-- A status bar item with the current Git branch. Click it to switch to
-- another branch or create one.
--
-- Works in neovim-gpui only (it needs the status bar); elsewhere setup() does
-- nothing.

local M = {}

local say = require("gpui.message")

local config = {
  icon = "git-branch",
  -- Show how far the branch is ahead of / behind its upstream.
  show_ahead_behind = true,
}

local item -- the status item
local repo -- { root = ..., gitdir = ... } for the current directory, or nil
local watcher -- fs_event on .git/HEAD
local refreshing, again = false, false

local function git(args, cwd, on_done)
  -- vim.system throws when it can't start: no git, or the folder is gone.
  local ok, err = pcall(vim.system, vim.list_extend({ "git" }, args), { cwd = cwd, text = true }, function(res)
    vim.schedule(function()
      on_done(res.code == 0, vim.trim(res.stdout or ""), vim.trim(res.stderr or ""))
    end)
  end)
  if not ok then
    vim.schedule(function()
      on_done(false, "", tostring(err))
    end)
  end
end

local function render(state)
  if not state then
    item:set({})
    return
  end
  local text = { { state.name } }
  if state.ahead and state.ahead > 0 then
    table.insert(text, { " \u{2191}" .. state.ahead, "gui.muted" })
  end
  if state.behind and state.behind > 0 then
    table.insert(text, { " \u{2193}" .. state.behind, "gui.muted" })
  end
  item:set({
    icon = config.icon,
    text = text,
    tooltip = state.detached and ("Detached HEAD at " .. state.name .. ". Click to switch branch")
      or ("Branch " .. state.name .. ". Click to switch branch"),
    on_click = M.pick,
  })
end

local function watch(gitdir)
  if watcher then
    watcher:stop()
    watcher = nil
  end
  if not gitdir then
    return
  end
  watcher = vim.uv.new_fs_event()
  -- Git replaces HEAD (and the refs) by renaming a lock file over them, so
  -- watch the directory and look for those names.
  watcher:start(gitdir, {}, function(err, name)
    if not err and (name == "HEAD" or name == "HEAD.lock" or name == "FETCH_HEAD") then
      vim.schedule(M.refresh)
    end
  end)
end

--- Look at the repository again (the branch may have changed outside).
function M.refresh()
  if not item then
    return
  end
  if refreshing then
    again = true
    return
  end
  refreshing = true
  local cwd = vim.fn.getcwd()
  local function done(state)
    refreshing = false
    render(state)
    if again then
      again = false
      M.refresh()
    end
  end
  git({ "rev-parse", "--absolute-git-dir", "--show-toplevel" }, cwd, function(ok, out)
    if not ok then
      if repo then
        repo = nil
        watch(nil)
      end
      return done(nil)
    end
    local gitdir, root = unpack(vim.split(out, "\n"))
    if not repo or repo.gitdir ~= gitdir then
      repo = { gitdir = gitdir, root = root }
      watch(gitdir)
    end
    git({ "symbolic-ref", "--quiet", "--short", "HEAD" }, root, function(ok2, branch)
      if not ok2 then
        -- Detached: name the commit.
        return git({ "rev-parse", "--short", "HEAD" }, root, function(ok3, sha)
          done(ok3 and { name = sha, detached = true } or nil)
        end)
      end
      if not config.show_ahead_behind then
        return done({ name = branch })
      end
      git({ "rev-list", "--left-right", "--count", "HEAD...@{upstream}" }, root, function(ok4, counts)
        local ahead, behind = counts:match("^(%d+)%s+(%d+)$")
        done({ name = branch, ahead = ok4 and tonumber(ahead), behind = ok4 and tonumber(behind) })
      end)
    end)
  end)
end

local function switch(args)
  local root = repo and repo.root
  if not root then
    return
  end
  git(vim.list_extend({ "switch" }, args), root, function(ok, _, err)
    if not ok then
      say("Branches", "git switch: " .. err, vim.log.levels.ERROR)
      return
    end
    vim.cmd("checktime")
    M.refresh()
  end)
end

--- Choose a branch to switch to.
function M.pick()
  local root = repo and repo.root
  if not root then
    return
  end
  git({
    "for-each-ref",
    "--sort=-committerdate",
    "--format=%(refname)%09%(refname:short)%09%(HEAD)%09%(committerdate:relative)",
    "refs/heads",
    "refs/remotes",
  }, root, function(ok, out, err)
    if not ok then
      say("Branches", "git: " .. err, vim.log.levels.ERROR)
      return
    end
    local choices, local_names = {}, {}
    local remotes = {}
    for line in vim.gsplit(out, "\n", { trimempty = true }) do
      local ref, short, head, when = unpack(vim.split(line, "\t"))
      if ref:find("^refs/heads/") then
        local_names[short] = true
        table.insert(choices, { name = short, current = head == "*", when = when })
      elseif not ref:find("/HEAD$") then
        table.insert(remotes, { name = short, remote = true, when = when })
      end
    end
    -- Remote branches with no local branch of the same name.
    for _, r in ipairs(remotes) do
      local name = r.name:match("^[^/]+/(.+)$")
      if name and not local_names[name] then
        r.track = name
        table.insert(choices, r)
      end
    end
    table.insert(choices, 1, { create = true })
    vim.ui.select(choices, {
      prompt = "Switch to branch",
      kind = "gpui.branch_picker",
      format_item = function(c)
        if c.create then
          return "Create a new branch\u{2026}"
        end
        return c.current and (c.name .. "  (current)") or c.name
      end,
      -- The quick pick's own additions: muted text and an icon.
      format_detail = function(c)
        return c.when or ""
      end,
      format_icon = function(c)
        if c.create then
          return "plus"
        end
        return c.remote and "cloud" or "git-branch"
      end,
    }, function(choice)
      if not choice or choice.current then
        return
      elseif choice.create then
        vim.ui.input({ prompt = "New branch name: " }, function(name)
          if name and name ~= "" then
            switch({ "--create", name })
          end
        end)
      elseif choice.track then
        switch({ "--track", choice.name })
      else
        switch({ choice.name })
      end
    end)
  end)
end

function M.setup(opts)
  -- Warn about unknown options and wrong types (once; never throws).
  local has_gui, gpui = pcall(require, "neovim_gpui")
  if has_gui and gpui.check_opts then
    gpui.check_opts("gpui.branch_picker.setup", config, opts)
  end
  config = vim.tbl_extend("force", config, opts or {})
  local ok, gui = pcall(require, "neovim_gpui")
  if not ok then
    return
  end
  item = gui.status_item({ id = "branch-picker" })
  local group = vim.api.nvim_create_augroup("gpui.branch_picker", { clear = true })
  vim.api.nvim_create_autocmd({ "DirChanged", "FocusGained", "VimEnter" }, {
    group = group,
    callback = function()
      M.refresh()
    end,
  })
  -- Fetches and pushes change ahead/behind without touching HEAD.
  vim.api.nvim_create_autocmd("ShellCmdPost", { group = group, callback = M.refresh })
  M.refresh()
end

return M
