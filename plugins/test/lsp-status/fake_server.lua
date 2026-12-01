-- A language server that runs inside Neovim, for tests and screenshots:
-- vim.lsp.start({ name = "fake", cmd = fake.cmd({ ... }) }). It answers
-- initialize and shutdown, and whatever `handlers` says, and the test can
-- make it send progress or diagnostics, or exit with a code.
--
--   local fake = dofile("plugins/test/lsp-status/fake_server.lua")
--   local id = vim.lsp.start({ name = "fake", cmd = fake.cmd({ handlers = {
--     ["textDocument/codeAction"] = function(params) return { ... } end,
--   } }), root_dir = dir })
--   fake.servers.fake.progress("t1", { kind = "begin", title = "indexing" })

local M = { servers = {} }

local default_caps = {
  textDocumentSync = 1,
  codeActionProvider = true,
  hoverProvider = true,
}

--- opts: name (to find it in M.servers), capabilities, handlers
--- ({ [method] = function(params, srv) return result end }), exit_code (when
--- asked to exit), server_info.
function M.cmd(opts)
  opts = opts or {}
  return function(dispatchers)
    local closing = false
    local next_id = 0
    local srv = { requests = {}, notifications = {}, dispatchers = dispatchers }
    M.servers[opts.name or "fake"] = srv

    function srv.request(method, params, callback, notify_reply_callback)
      next_id = next_id + 1
      local id = next_id
      srv.requests[#srv.requests + 1] = { method = method, params = params }
      local result = vim.NIL
      if method == "initialize" then
        result = {
          capabilities = opts.capabilities or default_caps,
          serverInfo = opts.server_info or { name = opts.name or "fake", version = "1.0.0" },
        }
      elseif opts.handlers and opts.handlers[method] then
        result = opts.handlers[method](params, srv)
      end
      vim.schedule(function()
        if callback then
          callback(nil, result)
        end
        if notify_reply_callback then
          notify_reply_callback(id)
        end
      end)
      return true, id
    end

    function srv.notify(method, params)
      srv.notifications[#srv.notifications + 1] = { method = method, params = params }
      if method == "exit" and not closing then
        closing = true
        vim.schedule(function()
          dispatchers.on_exit(opts.exit_code or 0, 0)
        end)
      end
      return true
    end

    function srv.is_closing()
      return closing
    end

    function srv.terminate()
      if not closing then
        closing = true
        vim.schedule(function()
          dispatchers.on_exit(0, 15)
        end)
      end
    end

    -- Things the test makes the server do.
    function srv.progress(token, value)
      dispatchers.notification("$/progress", { token = token, value = value })
    end
    function srv.publish(uri, diagnostics)
      dispatchers.notification("textDocument/publishDiagnostics", { uri = uri, diagnostics = diagnostics })
    end
    function srv.log(type, message)
      dispatchers.notification("window/logMessage", { type = type, message = message })
    end
    function srv.crash(code)
      closing = true
      dispatchers.on_exit(code, 0)
    end

    return srv
  end
end

return M
