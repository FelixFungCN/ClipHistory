local sqlite3 = require("hs.sqlite3")
local config = require("ClipHistory.config")

local M = {}
local db
local generation = 0
local listeners = {}

function M.generation()
  return generation
end

function M.onChange(fn)
  listeners[#listeners + 1] = fn
  return function()
    for i = #listeners, 1, -1 do
      if listeners[i] == fn then table.remove(listeners, i) end
    end
  end
end

local function changed()
  generation = generation + 1
  for _, fn in ipairs(listeners) do pcall(fn) end
end

local function shq(s)
  return "'" .. s:gsub("'", "'\\''") .. "'"
end

local function chmod600(path)
  if hs.fs.attributes(path) then
    hs.execute("/bin/chmod 600 " .. shq(path))
  end
end

local function escapeLike(s)
  return (s:gsub("[\\%%_]", function(c) return "\\" .. c end))
end

local function rows(sql)
  local out = {}
  for row in db:nrows(sql) do out[#out + 1] = row end
  return out
end

local CREATE_V2 = [[
  CREATE TABLE IF NOT EXISTS items (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    kind       TEXT    NOT NULL DEFAULT 'text',
    body       TEXT    NOT NULL DEFAULT '',
    data       BLOB,
    uti        TEXT,
    paths      TEXT,
    thumb      TEXT,
    hash       TEXT    NOT NULL DEFAULT '',
    src_bundle TEXT,
    src_name   TEXT,
    created_at INTEGER NOT NULL,
    size_bytes INTEGER NOT NULL DEFAULT 0
  );
  CREATE INDEX IF NOT EXISTS idx_items_hash ON items(hash);
  CREATE INDEX IF NOT EXISTS idx_items_created ON items(created_at DESC);
]]

local function backfillHashes()
  local updates = {}
  local stmt = db:prepare("SELECT id, body FROM items WHERE hash = ''")
  if stmt then
    for row in stmt:nrows() do
      updates[#updates + 1] = { id = tonumber(row.id), hash = hs.hash.SHA256(row.body or "") }
    end
    stmt:finalize()
  end
  if #updates == 0 then return end

  local up = db:prepare("UPDATE items SET hash = ? WHERE id = ?")
  if not up then return end
  db:exec("BEGIN")
  for _, u in ipairs(updates) do
    up:bind_values(u.hash, u.id)
    up:step()
    up:reset()
  end
  up:finalize()
  db:exec("COMMIT")
end

local function migrateV1()
  local alters = {
    "ALTER TABLE items ADD COLUMN kind TEXT NOT NULL DEFAULT 'text'",
    "ALTER TABLE items ADD COLUMN data BLOB",
    "ALTER TABLE items ADD COLUMN uti TEXT",
    "ALTER TABLE items ADD COLUMN paths TEXT",
    "ALTER TABLE items ADD COLUMN thumb TEXT",
    "ALTER TABLE items ADD COLUMN hash TEXT NOT NULL DEFAULT ''",
  }
  for _, sql in ipairs(alters) do db:exec(sql) end
  db:exec("CREATE INDEX IF NOT EXISTS idx_items_hash ON items(hash)")
  db:exec("CREATE INDEX IF NOT EXISTS idx_items_created ON items(created_at DESC)")
  backfillHashes()
  db:exec("PRAGMA user_version = 2;")
end

function M.open(path, retried)
  local d, err = sqlite3.open(path)
  if not d then return nil, err end
  db = d

  db:exec("PRAGMA journal_mode = WAL;")
  db:exec("PRAGMA synchronous = NORMAL;")
  db:exec("PRAGMA secure_delete = ON;")

  local qc = rows("PRAGMA quick_check;")
  if not (qc[1] and qc[1].quick_check == "ok") then
    db:close()
    db = nil
    local ts = os.time()
    os.rename(path, path .. ".broken-" .. ts)
    os.rename(path .. "-wal", path .. ".broken-" .. ts .. "-wal")
    os.rename(path .. "-shm", path .. ".broken-" .. ts .. "-shm")
    if not retried then return M.open(path, true) end
    return nil, "database corrupt"
  end

  local version = 0
  local v = rows("PRAGMA user_version;")
  if v[1] then version = tonumber(v[1].user_version) or 0 end

  if version == 0 then
    db:exec(CREATE_V2)
    db:exec("PRAGMA user_version = 2;")
  elseif version == 1 then
    migrateV1()
  elseif version ~= 2 then
    return nil, "unknown schema version " .. tostring(version)
  end

  chmod600(path)
  chmod600(path .. "-wal")
  chmod600(path .. "-shm")
  return true
end

function M.close()
  if db then db:close(); db = nil end
end

local function findByHash(hash)
  if not hash or hash == "" then return nil end
  local stmt = db:prepare("SELECT id FROM items WHERE hash = ? ORDER BY created_at DESC, id DESC LIMIT 1")
  if not stmt then return nil end
  stmt:bind_values(hash)
  local row
  for r in stmt:nrows() do row = r end
  stmt:finalize()
  return row and tonumber(row.id)
end

function M.insert(item)
  local now = os.time()
  local hash = item.hash or ""
  local existing = findByHash(hash)

  if existing then
    local stmt = db:prepare([[UPDATE items
      SET created_at = ?, src_bundle = ?, src_name = ?, body = ?, paths = ?, size_bytes = ?
      WHERE id = ?]])
    if not stmt then return nil end
    stmt:bind_values(now, item.src_bundle, item.src_name, item.body or "",
      item.paths, item.size_bytes or 0, existing)
    stmt:step()
    stmt:finalize()
    changed()
    return existing
  end

  local stmt = db:prepare([[INSERT INTO items
    (kind, body, data, uti, paths, thumb, hash, src_bundle, src_name, created_at, size_bytes)
    VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)]])
  if not stmt then return nil end
  stmt:bind_values(item.kind or "text", item.body or "", nil, item.uti, item.paths,
    item.thumb, hash, item.src_bundle, item.src_name, now, item.size_bytes or 0)
  if item.data then stmt:bind_blob(3, item.data) end
  stmt:step()
  stmt:finalize()
  changed()
  return tonumber(db:last_insert_rowid())
end

function M.get(id)
  local stmt = db:prepare([[SELECT id, kind, body, data, uti, paths, thumb,
    src_bundle, src_name, created_at, size_bytes FROM items WHERE id = ?]])
  if not stmt then return nil end
  stmt:bind_values(tonumber(id))
  local out
  for row in stmt:nrows() do out = row end
  stmt:finalize()
  return out
end

local function buildWhere(keywords, kind)
  local where, binds = {}, {}
  if kind == "text" or kind == "image" or kind == "file" then
    where[#where + 1] = "kind = ?"
    binds[#binds + 1] = kind
  end
  if kind ~= "image" then
    for _, kw in ipairs(keywords or {}) do
      if kw ~= "" then
        where[#where + 1] = "body LIKE ? ESCAPE '\\'"
        binds[#binds + 1] = "%" .. escapeLike(kw) .. "%"
      end
    end
  end
  return where, binds
end

local function searchRows(cols, keywords, limit, kind)
  limit = limit or config.searchLimit
  local where, binds = buildWhere(keywords, kind)

  local sql = "SELECT " .. cols .. " FROM items"
  if #where > 0 then sql = sql .. " WHERE " .. table.concat(where, " AND ") end
  sql = sql .. " ORDER BY created_at DESC, id DESC LIMIT " .. limit

  local stmt = db:prepare(sql)
  if not stmt then return {} end
  if #binds > 0 then stmt:bind_values(table.unpack(binds)) end
  local out = {}
  for row in stmt:nrows() do out[#out + 1] = row end
  stmt:finalize()
  return out
end

function M.search(keywords, limit, kind)
  return searchRows("id, kind, body, src_bundle, src_name, created_at, size_bytes, uti, paths, thumb",
    keywords, limit, kind)
end

-- 面板列表只需要前 300 字，让 SQLite 直接截断，避免把超长条目整段读进 Lua
function M.searchDisplay(keywords, limit, kind)
  return searchRows("id, kind, substr(body, 1, 300) AS body, src_bundle, src_name, created_at, size_bytes, uti, paths, thumb",
    keywords, limit, kind)
end

function M.count(keywords, kind)
  local where, binds = buildWhere(keywords, kind)
  local sql = "SELECT COUNT(*) AS n FROM items"
  if #where > 0 then sql = sql .. " WHERE " .. table.concat(where, " AND ") end
  local stmt = db:prepare(sql)
  if not stmt then return 0 end
  if #binds > 0 then stmt:bind_values(table.unpack(binds)) end
  local n = 0
  for row in stmt:nrows() do n = tonumber(row.n) or 0 end
  stmt:finalize()
  return n
end

-- 从历史粘贴后按「重新复制一次」处理：与 insert 命中已有条目时一致，刷新时间、来源
function M.recopy(id, src_bundle, src_name)
  local stmt = db:prepare([[UPDATE items
    SET created_at = ?, src_bundle = ?, src_name = ?
    WHERE id = ?]])
  if not stmt then return false end
  stmt:bind_values(os.time(), src_bundle, src_name, tonumber(id))
  stmt:step()
  stmt:finalize()
  changed()
  return true
end

function M.delete(id)
  local stmt = db:prepare("DELETE FROM items WHERE id = ?")
  if not stmt then return false end
  stmt:bind_values(tonumber(id))
  stmt:step()
  stmt:finalize()
  changed()
  return true
end

function M.cleanupBinary(days)
  days = tonumber(days) or 30
  local cutoff = os.time() - math.floor(days * 86400)
  local stmt = db:prepare("DELETE FROM items WHERE kind IN ('image', 'file') AND created_at < ?")
  if not stmt then return 0 end
  stmt:bind_values(cutoff)
  stmt:step()
  stmt:finalize()
  local ok, n = pcall(function() return db:changes() end)
  n = (ok and tonumber(n)) or 0
  if n > 0 then changed() end
  return n
end

return M
