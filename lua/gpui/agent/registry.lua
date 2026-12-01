-- The ACP Registry (https://agentclientprotocol.com/registry): the agents
-- Zed and JetBrains offer, with how to install and launch each. Agents
-- installed from it are remembered in stdpath("data")/agent_panel.

local M = {}

M.url = "https://cdn.agentclientprotocol.com/registry/v1/latest/registry.json"

local data_dir = vim.fn.stdpath("data") .. "/agent_panel"
local cache_file = vim.fn.stdpath("cache") .. "/agent_panel/registry.json"

local json_opts = { luanil = { object = true, array = true } }

local function read_json(path)
  local f = io.open(path, "r")
  if not f then
    return nil
  end
  local text = f:read("a")
  f:close()
  local ok, value = pcall(vim.json.decode, text, json_opts)
  return ok and value or nil
end

local function write_json(path, value)
  vim.fn.mkdir(vim.fn.fnamemodify(path, ":h"), "p")
  local f = assert(io.open(path, "w"))
  f:write(vim.json.encode(value))
  f:close()
end

local function run(cmd, opts, cb)
  local ok, err = pcall(vim.system, cmd, vim.tbl_extend("force", { text = true }, opts or {}), function(res)
    vim.schedule(function()
      cb(res.code == 0, vim.trim((res.stderr ~= "" and res.stderr) or res.stdout or ""), res.stdout or "")
    end)
  end)
  if not ok then
    vim.schedule(function()
      cb(false, tostring(err), "")
    end)
  end
end

---------------------------------------------------------------------------
-- Fetching
---------------------------------------------------------------------------

--- The registry's agents: cb(agents, err). Falls back to the last copy
--- fetched when offline. A `url` that's a local path is read directly.
function M.fetch(url, cb)
  url = url or M.url
  local function done(text, err)
    local ok, reg = pcall(vim.json.decode, text or "", json_opts)
    if ok and type(reg) == "table" and type(reg.agents) == "table" then
      return cb(reg.agents)
    end
    local cached = read_json(cache_file)
    if cached and cached.agents then
      return cb(cached.agents, (err or "bad registry") .. " (showing the last copy fetched)")
    end
    cb(nil, err or "The registry could not be read")
  end
  if not url:match("^https?://") then
    local f = io.open(vim.fn.expand(url), "r")
    if not f then
      return done(nil, "Cannot read " .. url)
    end
    local text = f:read("a")
    f:close()
    return vim.schedule(function()
      done(text)
    end)
  end
  run({ "curl", "-fsSL", "--max-time", "20", url }, {}, function(ok, err, out)
    if ok then
      vim.fn.mkdir(vim.fn.fnamemodify(cache_file, ":h"), "p")
      local f = io.open(cache_file, "w")
      if f then
        f:write(out)
        f:close()
      end
      done(out)
    else
      done(nil, "Could not fetch the registry: " .. err)
    end
  end)
end

---------------------------------------------------------------------------
-- Choosing how to install
---------------------------------------------------------------------------

local platform_cache
--- This machine's registry platform key, e.g. "linux-x86_64" or
--- "darwin-aarch64" (with "-musl" on musl Linux).
function M.platform()
  if platform_cache then
    return platform_cache
  end
  local u = vim.uv.os_uname()
  local os_name = ({ Darwin = "darwin", Linux = "linux", Windows_NT = "windows" })[u.sysname]
    or u.sysname:lower()
  local arch = ({ arm64 = "aarch64", aarch64 = "aarch64", x86_64 = "x86_64", AMD64 = "x86_64", x64 = "x86_64" })[u.machine]
    or u.machine
  local key = os_name .. "-" .. arch
  if os_name == "linux" and #vim.fn.glob("/lib/ld-musl-*", true, true) > 0 then
    key = key .. "-musl"
  end
  platform_cache = key
  return key
end

--- How an agent would be installed here: { kind = "binary"|"npx"|"uvx",
--- ... } or nil and why not. Binaries need nothing else installed, so
--- they come first.
function M.method(agent)
  local d = agent.distribution or {}
  local target = d.binary and d.binary[M.platform()]
  if target then
    return { kind = "binary", target = target }
  end
  if d.npx and vim.fn.executable("npx") == 1 then
    return { kind = "npx", spec = d.npx }
  end
  if d.uvx and vim.fn.executable("uvx") == 1 then
    return { kind = "uvx", spec = d.uvx }
  end
  if d.npx then
    return nil, "needs Node.js (npx)"
  elseif d.uvx then
    return nil, "needs uv (uvx)"
  end
  return nil, "not available for " .. M.platform()
end

---------------------------------------------------------------------------
-- Installed agents
---------------------------------------------------------------------------

local installed_file = data_dir .. "/installed.json"

--- id -> { id, name, version, cmd, env, dir? }
function M.installed()
  return read_json(installed_file) or {}
end

local function save(id, entry)
  local all = M.installed()
  all[id] = entry
  write_json(installed_file, all)
end

local function sha256(path, cb)
  local cmd = vim.fn.executable("sha256sum") == 1 and { "sha256sum", path } or { "shasum", "-a", "256", path }
  run(cmd, {}, function(ok, err, out)
    cb(ok and out:match("^(%x+)") or nil, err)
  end)
end

local function extract(archive, dir, cb)
  local lower = archive:lower()
  if lower:match("%.zip$") then
    run({ "unzip", "-oq", archive, "-d", dir }, {}, cb)
  elseif lower:match("%.tar%.gz$") or lower:match("%.tgz$") or lower:match("%.tar%.bz2$") or lower:match("%.tbz2$") then
    run({ "tar", "-xf", archive, "-C", dir }, {}, cb)
  else
    -- A bare executable.
    local dest = dir .. "/" .. vim.fs.basename(archive)
    vim.uv.fs_rename(archive, dest)
    cb(true, "")
  end
end

--- Install an agent; on_progress(text) reports steps, cb(entry, err)
--- finishes. npx and uvx agents download on first launch.
function M.install(agent, on_progress, cb)
  local how, why = M.method(agent)
  if not how then
    return cb(nil, agent.name .. " " .. why)
  end
  local entry = { id = agent.id, name = agent.name, version = agent.version, env = vim.empty_dict() }
  if how.kind == "npx" then
    entry.cmd = vim.list_extend({ "npx", "-y", how.spec.package }, how.spec.args or {})
    entry.base = { "npx", "-y", how.spec.package }
    entry.env = how.spec.env or entry.env
    save(agent.id, entry)
    return cb(entry)
  elseif how.kind == "uvx" then
    entry.cmd = vim.list_extend({ "uvx", how.spec.package }, how.spec.args or {})
    entry.base = { "uvx", how.spec.package }
    entry.env = how.spec.env or entry.env
    save(agent.id, entry)
    return cb(entry)
  end
  local t = how.target
  local dir = ("%s/agents/%s/%s"):format(data_dir, agent.id, agent.version or "latest")
  vim.fn.delete(dir, "rf")
  vim.fn.mkdir(dir, "p")
  local archive = dir .. "/" .. (t.archive:match("([^/?#]+)[?#]?[^/]*$") or "download")
  on_progress("Downloading " .. agent.name .. "…")
  run({ "curl", "-fsSL", "-o", archive, t.archive }, {}, function(ok, err)
    if not ok then
      return cb(nil, "Download failed: " .. err)
    end
    local function unpack()
      on_progress("Unpacking…")
      extract(archive, dir, function(ok2, err2)
        if not ok2 then
          return cb(nil, "Could not unpack: " .. err2)
        end
        if vim.uv.fs_stat(archive) then
          os.remove(archive)
        end
        local exe = vim.fs.normalize(dir .. "/" .. t.cmd:gsub("^%./", ""):gsub("\\", "/"))
        if not vim.uv.fs_stat(exe) then
          return cb(nil, "The download has no " .. t.cmd)
        end
        vim.uv.fs_chmod(exe, tonumber("755", 8))
        entry.cmd = vim.list_extend({ exe }, t.args or {})
        entry.base = { exe }
        entry.env = t.env or entry.env
        entry.dir = dir
        save(agent.id, entry)
        cb(entry)
      end)
    end
    if not t.sha256 then
      return unpack()
    end
    on_progress("Checking…")
    sha256(archive, function(sum, err3)
      if not sum then
        return cb(nil, "Could not check the download: " .. (err3 or ""))
      end
      if sum:lower() ~= t.sha256:lower() then
        vim.fn.delete(dir, "rf")
        return cb(nil, "The download's checksum doesn't match; not installed")
      end
      unpack()
    end)
  end)
end

function M.uninstall(id)
  local all = M.installed()
  local entry = all[id]
  if entry and entry.dir then
    vim.fn.delete(vim.fn.fnamemodify(entry.dir, ":h"), "rf")
  end
  all[id] = nil
  write_json(installed_file, vim.tbl_isempty(all) and vim.empty_dict() or all)
end

--- The agent chosen last, by name, kept across restarts.
function M.selected()
  local s = read_json(data_dir .. "/selected.json")
  return s and s.name
end

function M.select(name)
  write_json(data_dir .. "/selected.json", { name = name })
end

return M
