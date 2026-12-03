-- Finding tasks in a folder: Cargo.toml, package.json, Makefile, justfile
-- and .vscode/tasks.json. Plain Lua, no GUI, so it can be tested alone.
--
-- A task is { id, name, source, file, cmd (a list), cwd, env, desc,
-- prompt (arguments to ask for before running), interactive }.
-- discover(root) returns tasks, skipped; skipped lists what was found
-- but can't run here: { name, file, reason }.

local M = {}

-- The file names each source reads, in the order it looks for them. The
-- panel refreshes when one of these is saved, so a name added here is
-- watched too.
M.files = {
  cargo = { "Cargo.toml" },
  npm = { "package.json" },
  make = { "GNUmakefile", "makefile", "Makefile" },
  just = { "justfile", "Justfile", ".justfile", "JUSTFILE" },
  vscode = { ".vscode/tasks.json" },
}

local uv = vim.uv

local function exists(path)
  return uv.fs_stat(path) ~= nil
end

local function read(path)
  local fd = io.open(path, "rb")
  if not fd then
    return nil
  end
  local text = fd:read("*a")
  fd:close()
  return text
end

-- The first of names that the folder holds, spelled exactly so. A stat
-- would match any case on a case-insensitive file system (macOS), so
-- "makefile" would find a "Makefile" and the task would open the wrong
-- name; the folder's listing has the real spelling.
local function first_existing(root, names)
  local present = {}
  local handle = uv.fs_scandir(root)
  if handle then
    while true do
      local name = uv.fs_scandir_next(handle)
      if not name then
        break
      end
      present[name] = true
    end
  end
  for _, n in ipairs(names) do
    if present[n] then
      return n
    end
  end
end

---------------------------------------------------------------------------
-- Cargo
---------------------------------------------------------------------------

local function cargo(root, out)
  local text = read(root .. "/" .. M.files.cargo[1])
  if not text then
    return
  end
  local workspace = text:find("^%s*%[workspace%]") or text:find("\n%s*%[workspace%]")
  local package = text:find("^%s*%[package%]") or text:find("\n%s*%[package%]")
  -- `cargo run` only makes sense with a binary: src/main.rs, src/bin, a
  -- [[bin]] table, or a workspace (whose default members may have one).
  local has_bin = exists(root .. "/src/main.rs")
    or exists(root .. "/src/bin")
    or text:find("%[%[bin%]%]") ~= nil
    or (workspace ~= nil and not package)
  local ws = workspace and { "--workspace" } or {}
  local function add(name, args, desc, interactive)
    local cmd = { "cargo", name, "--color=always" }
    vim.list_extend(cmd, args)
    out[#out + 1] = {
      id = "cargo:" .. name,
      name = "cargo " .. name .. (#args > 0 and (" " .. table.concat(args, " ")) or ""),
      source = "cargo",
      file = "Cargo.toml",
      cmd = cmd,
      cwd = root,
      desc = desc,
      interactive = interactive,
    }
  end
  add("build", ws, "Compile the package")
  add("check", ws, "Check for errors without building")
  add("clippy", ws, "Lint with Clippy")
  add("test", ws, "Run the tests")
  if has_bin then
    add("run", {}, "Build and run the binary", false)
  end
end

---------------------------------------------------------------------------
-- package.json
---------------------------------------------------------------------------

local function npm(root, out, skipped)
  local text = read(root .. "/" .. M.files.npm[1])
  if not text then
    return
  end
  local ok, pkg = pcall(vim.json.decode, text)
  if not ok or type(pkg) ~= "table" then
    skipped[#skipped + 1] = { name = "package.json", file = "package.json", reason = "can't be read as JSON" }
    return
  end
  if type(pkg.scripts) ~= "table" then
    return
  end
  local runner = "npm"
  if exists(root .. "/pnpm-lock.yaml") then
    runner = "pnpm"
  elseif exists(root .. "/yarn.lock") then
    runner = "yarn"
  elseif exists(root .. "/bun.lockb") or exists(root .. "/bun.lock") then
    runner = "bun"
  end
  local names = vim.tbl_keys(pkg.scripts)
  table.sort(names)
  for _, name in ipairs(names) do
    local script = pkg.scripts[name]
    if type(script) == "string" then
      out[#out + 1] = {
        id = "npm:" .. name,
        name = name,
        source = "npm",
        file = "package.json",
        cmd = { runner, "run", name },
        cwd = root,
        desc = script,
      }
    end
  end
end

---------------------------------------------------------------------------
-- Makefile
---------------------------------------------------------------------------

-- Targets of a Makefile: lines `name:` (not `:=`), without patterns or
-- variables, and not special targets like .PHONY.
function M.make_targets(text)
  local targets, seen = {}, {}
  local comment
  for line in (text .. "\n"):gmatch("([^\n]*)\n") do
    if line:match("^##?%s*(.-)%s*$") and not line:match("^\t") then
      comment = line:match("^##?%s*(.-)%s*$")
    end
    if not line:match("^[\t ]") and not line:match("^#") then
      local names, rest = line:match("^([^:=#]+):(.*)$")
      if names and not rest:match("^=") and not rest:match("^:=") then
        -- `a b: deps` defines two targets; `target: ## help` is a
        -- common way to document one.
        local help = rest:match("##%s*(.-)%s*$")
        for name in names:gmatch("%S+") do
          if not name:match("^%.") and not name:find("[%%$]") and not seen[name] then
            seen[name] = true
            targets[#targets + 1] = { name = name, desc = help or comment }
          end
        end
      end
      comment = nil
    end
  end
  return targets
end

local function make(root, out)
  local file = first_existing(root, M.files.make)
  if not file then
    return
  end
  local text = read(root .. "/" .. file) or ""
  for _, t in ipairs(M.make_targets(text)) do
    out[#out + 1] = {
      id = "make:" .. t.name,
      name = t.name,
      source = "make",
      file = file,
      cmd = { "make", t.name },
      cwd = root,
      desc = t.desc,
    }
  end
end

---------------------------------------------------------------------------
-- justfile
---------------------------------------------------------------------------

-- Recipes of a justfile: `name params*: deps`, skipping private ones
-- (`_name` or `[private]`), settings, aliases and variables. Parameters
-- without a default are asked for when the recipe runs.
function M.just_recipes(text)
  local recipes = {}
  local comment, private = nil, false
  for line in (text .. "\n"):gmatch("([^\n]*)\n") do
    if line:match("^%s*$") then
      comment, private = nil, false
    elseif line:match("^#") then
      comment = line:match("^#%s*(.-)%s*$")
    elseif line:match("^%[") then
      if line:find("private") then
        private = true
      end
    elseif not line:match("^[\t ]") then
      local head = line:match("^@?([%w_%-]+[^:]*):[^=]") or line:match("^@?([%w_%-]+[^:]*):$")
      local word = line:match("^(%S+)")
      local keyword = word == "set" or word == "alias" or word == "export" or word == "import" or word == "mod"
      if head and not keyword and not line:match("^[%w_%-]+%s*:=") then
        local name = head:match("^([%w_%-]+)")
        local params = {}
        for p in head:sub(#name + 1):gmatch("%S+") do
          params[#params + 1] = p
        end
        local required = {}
        for _, p in ipairs(params) do
          local bare = p:gsub("^[%*%+%$]+", "")
          if not bare:find("=") then
            required[#required + 1] = bare
          end
        end
        if not private and not name:match("^_") then
          recipes[#recipes + 1] = { name = name, desc = comment, params = required }
        end
      end
      comment, private = nil, false
    end
  end
  return recipes
end

local function just(root, out)
  local file = first_existing(root, M.files.just)
  if not file then
    return
  end
  local text = read(root .. "/" .. file) or ""
  for _, r in ipairs(M.just_recipes(text)) do
    out[#out + 1] = {
      id = "just:" .. r.name,
      name = r.name,
      source = "just",
      file = file,
      cmd = { "just", r.name },
      cwd = root,
      desc = r.desc,
      prompt = #r.params > 0 and table.concat(r.params, " ") or nil,
    }
  end
end

---------------------------------------------------------------------------
-- .vscode/tasks.json
---------------------------------------------------------------------------

-- tasks.json is JSON with comments and trailing commas.
function M.strip_jsonc(text)
  local out = {}
  local i, n = 1, #text
  local in_str = false
  while i <= n do
    local c = text:sub(i, i)
    if in_str then
      out[#out + 1] = c
      if c == "\\" then
        out[#out + 1] = text:sub(i + 1, i + 1)
        i = i + 1
      elseif c == '"' then
        in_str = false
      end
    elseif c == '"' then
      in_str = true
      out[#out + 1] = c
    elseif text:sub(i, i + 1) == "//" then
      local e = text:find("\n", i, true) or n + 1
      i = e - 1
    elseif text:sub(i, i + 1) == "/*" then
      local _, e = text:find("*/", i + 2, true)
      i = (e or n)
    else
      out[#out + 1] = c
    end
    i = i + 1
  end
  local s = table.concat(out)
  -- Trailing commas before } or ] (outside strings: commas inside strings
  -- followed by a brace are rare enough in tasks.json to accept).
  s = s:gsub(",(%s*[%]}])", "%1")
  return s
end

local os_key = (vim.fn.has("win32") == 1 and "windows") or (vim.fn.has("mac") == 1 and "osx") or "linux"

-- ${...} variables we know. Others (${input:x}, ${command:x}, ${config:x})
-- make the task one we can't run.
local function expand(s, vars)
  if type(s) ~= "string" then
    return s
  end
  local bad
  local res = s:gsub("%${([^}]+)}", function(name)
    local env = name:match("^env:(.+)$")
    if env then
      return os.getenv(env) or ""
    end
    local v = vars[name]
    if v == nil then
      bad = bad or name
      return ""
    end
    return v
  end)
  return res, bad
end

local function quote(arg)
  if type(arg) == "table" then
    -- { value = "x", quoting = "escape"|"strong"|"weak" }: quote it ourselves.
    arg = arg.value
  end
  arg = tostring(arg)
  if arg:match("^[%w%-%_%.%/%=%:%,%+@]+$") then
    return arg
  end
  return "'" .. arg:gsub("'", "'\\''") .. "'"
end

local function vscode(root, out, skipped, ctx)
  local file = M.files.vscode[1]
  local text = read(root .. "/" .. file)
  if not text then
    return
  end
  local ok, data = pcall(vim.json.decode, M.strip_jsonc(text))
  if not ok or type(data) ~= "table" then
    skipped[#skipped + 1] = { name = "tasks.json", file = file, reason = "can't be read as JSON" }
    return
  end
  local cur = ctx.file or ""
  local rel = cur ~= "" and vim.fs.relpath(root, cur) or cur
  local vars = {
    workspaceFolder = root,
    workspaceRoot = root,
    workspaceFolderBasename = vim.fs.basename(root),
    cwd = root,
    file = cur,
    fileDirname = cur ~= "" and vim.fs.dirname(cur) or "",
    fileBasename = cur ~= "" and vim.fs.basename(cur) or "",
    fileBasenameNoExtension = cur ~= "" and vim.fn.fnamemodify(cur, ":t:r") or "",
    fileExtname = cur ~= "" and ("." .. vim.fn.fnamemodify(cur, ":e")) or "",
    relativeFile = rel or "",
    lineNumber = tostring(ctx.line or 1),
    pathSeparator = "/",
    ["/"] = "/",
    userHome = os.getenv("HOME") or "",
  }
  -- Options at the top level apply to every task.
  local top_opts = data.options or {}
  local top_os = data[os_key] or {}
  for i, raw in ipairs(type(data.tasks) == "table" and data.tasks or {}) do
    local t = vim.tbl_deep_extend("force", {}, raw, raw[os_key] or {})
    local label = t.label or t.taskName or (type(t.command) == "string" and t.command) or ("task " .. i)
    local typ = t.type or top_os.type or data.type or "process"
    local reason
    local command = t.command or top_os.command or data.command
    if typ ~= "shell" and typ ~= "process" then
      reason = ('type "%s" needs a VS Code extension'):format(typ)
    elseif not command then
      reason = t.dependsOn and "only runs other tasks (dependsOn)" or "has no command"
    elseif t.dependsOn then
      reason = "depends on other tasks (dependsOn)"
    end
    if not reason then
      local opts = vim.tbl_deep_extend("force", {}, top_opts, t.options or {})
      local args = t.args or (not t.command and (top_os.args or data.args)) or {}
      local cwd, bad = expand(opts.cwd or root, vars)
      local cmd, bad2 = expand(type(command) == "table" and command.value or command, vars)
      bad = bad or bad2
      local eargs = {}
      for _, a in ipairs(args) do
        local v, b = expand(type(a) == "table" and a.value or a, vars)
        bad = bad or b
        eargs[#eargs + 1] = v
      end
      local env = {}
      for k, v in pairs(opts.env or {}) do
        local ev, b = expand(v, vars)
        bad = bad or b
        env[k] = ev
      end
      if bad then
        reason = ("uses ${%s}"):format(bad)
      else
        if cwd and not cwd:match("^/") and not cwd:match("^%a:[/\\]") then
          cwd = root .. "/" .. cwd
        end
        local full
        if typ == "shell" then
          local line = cmd
          for _, a in ipairs(eargs) do
            line = line .. " " .. quote(a)
          end
          if vim.fn.has("win32") == 1 then
            full = { "cmd.exe", "/c", line }
          else
            full = { "sh", "-c", line }
          end
        else
          full = { cmd }
          vim.list_extend(full, eargs)
        end
        local display = table.concat(vim.tbl_map(tostring, { cmd, unpack(eargs) }), " ")
        out[#out + 1] = {
          id = "vscode:" .. label,
          name = label,
          source = "vscode",
          file = file,
          cmd = full,
          cwd = cwd,
          env = next(env) and env or nil,
          desc = t.detail or display,
          background = t.isBackground or nil,
        }
      end
    end
    if reason then
      skipped[#skipped + 1] = { name = label, file = file, reason = reason }
    end
  end
end

---------------------------------------------------------------------------

M.sources = {
  { name = "cargo", fn = cargo },
  { name = "npm", fn = npm },
  { name = "make", fn = make },
  { name = "just", fn = just },
  { name = "vscode", fn = vscode },
}

--- Autocmd patterns for every file a source reads (the last part of each
--- path, which a pattern without a slash matches against).
function M.file_patterns()
  local out = {}
  for _, s in ipairs(M.sources) do
    for _, f in ipairs(M.files[s.name] or {}) do
      out[#out + 1] = vim.fs.basename(f)
    end
  end
  return out
end

--- The tasks in a folder. `enabled` names the sources to look at (all by
--- default); ctx = { file, line } fills ${file} and friends in tasks.json.
function M.discover(root, enabled, ctx)
  local tasks, skipped = {}, {}
  for _, s in ipairs(M.sources) do
    if not enabled or enabled[s.name] ~= false then
      local ok, err = pcall(s.fn, root, tasks, skipped, ctx or {})
      if not ok then
        skipped[#skipped + 1] = { name = s.name, file = s.name, reason = "couldn't be read: " .. tostring(err) }
      end
    end
  end
  return tasks, skipped
end

--- A user task from setup({ tasks = ... }): `cmd` a string (run by the
--- shell) or a list, `name`, `cwd`, `env`, `desc`, `interactive`.
function M.user_task(spec, key, root)
  if type(spec) == "string" then
    spec = { cmd = spec }
  end
  local name = spec.name or (type(key) == "string" and key) or (type(spec.cmd) == "string" and spec.cmd) or "task"
  local cmd = spec.cmd
  if type(cmd) == "string" then
    cmd = vim.fn.has("win32") == 1 and { "cmd.exe", "/c", cmd } or { "sh", "-c", cmd }
  end
  return {
    id = "user:" .. name,
    name = name,
    source = "user",
    file = nil,
    cmd = cmd,
    cwd = spec.cwd and vim.fs.normalize(spec.cwd) or root,
    env = spec.env,
    desc = spec.desc or (type(spec.cmd) == "string" and spec.cmd) or nil,
    interactive = spec.interactive,
    prompt = spec.prompt,
  }
end

return M
