-- A stand-in for neotest, for the specs: the parts of its API the panel
-- uses (a client with listeners, trees, results; neotest.run), recording
-- the runs asked for. Events are sent with fake.emit(event, ...).

local F = { runs = {}, stops = {}, run_lasts = 0 }

local Node = {}
Node.__index = Node
function Node:data()
  return self._data
end
function Node:children()
  return self._children
end

-- { id, type, name, path, range, children }
function F.tree(spec)
  local kids = {}
  for _, c in ipairs(spec.children or {}) do
    kids[#kids + 1] = F.tree(c)
  end
  return setmetatable({
    _data = { id = spec.id, type = spec.type, name = spec.name, path = spec.path, range = spec.range },
    _children = kids,
  }, Node)
end

F.trees = {} -- adapter -> tree
F.results = {} -- adapter -> results

local events = { discover_positions = {}, run = {}, results = {}, started = {}, starting = {}, test_file_focused = {}, test_focused = {} }

local client = {
  _events = { listeners = events },
}
function client:get_adapters()
  local ids = vim.tbl_keys(F.trees)
  table.sort(ids)
  return ids
end
function client:get_position(id, args)
  assert(id == nil, "the panel asks for whole trees")
  return F.trees[args.adapter]
end
function client:get_results(adapter)
  return F.results[adapter] or {}
end

-- The client a consumer gets: listeners are set by name.
function F.consumer_client(name)
  return setmetatable({
    listeners = setmetatable({}, {
      __newindex = function(_, k, v)
        assert(events[k], "no event " .. k)
        events[k][name] = v
      end,
    }),
  }, { __index = client })
end

function F.emit(event, ...)
  for _, fn in pairs(events[event]) do
    fn(...)
  end
end

F.client = client

-- The neotest module: setup() calls the consumers, then neotest.run works.
local consumers = {}
local neotest = {}
function neotest.setup(cfg)
  for name, c in pairs((cfg or {}).consumers or {}) do
    consumers[name] = c(F.consumer_client(name)) or {}
  end
  consumers.run = {
    run = function(args)
      F.runs[#F.runs + 1] = args
    end,
    stop = function(args)
      F.stops[#F.stops + 1] = args
    end,
    run_last = function()
      F.run_lasts = F.run_lasts + 1
    end,
    get_last_run = function()
      return F.runs[#F.runs] and "x" or nil
    end,
  }
  F.setup_cfg = cfg
end
setmetatable(neotest, {
  __index = function(_, k)
    return consumers[k]
  end,
})
F.neotest = neotest

function F.install()
  package.loaded["neotest"] = neotest
  package.loaded["neotest.config"] = { diagnostic = { enabled = true } }
end

return F
