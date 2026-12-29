local config = require("ClipHistory.config")
local db = require("ClipHistory.db")
local capture = require("ClipHistory.capture")

local M = {}
local log = hs.logger.new("ClipHistory.panel", "warning")

local wv, uc
local visible = false
local focusedOnce = false
local pendingFocus = false
local pageReady = false
local currentQuery = ""
local currentKind = "all"
local targetBundle
local hsApp
local lastFrame
local lastGen, lastQuery, lastKind
local sentThumbs = {}
local pasteScheduled = false
local hideTimer, pasteTimer
local fontScale = tonumber(hs.settings.get("ClipHistory.fontScale")) or 1

local UI_PATH = (os.getenv("HOME") or "") .. "/.hammerspoon/ClipHistory/ui/panel.html"

local function panelFrameOn(screen)
  local f = screen:fullFrame()
  local w, h = config.panelWidth, config.panelHeight
  return {
    x = math.floor(f.x + (f.w - w) / 2),
    y = math.floor(f.y + (f.h - h) * 0.32),
    w = w,
    h = h,
  }
end

local function targetScreen()
  local win = hs.window.focusedWindow()
  if win then
    local s = win:screen()
    if s then return s end
  end
  local app = hs.application.frontmostApplication()
  if app then
    local w = app:mainWindow()
    if w then
      local s = w:screen()
      if s then return s end
    end
  end
  return hs.mouse.getCurrentScreen() or hs.screen.mainScreen()
end

local function clipBody(s)
  local pos = utf8.offset(s, 301)
  if not pos then return s end
  return s:sub(1, pos - 1)
end

local DISPLAY_LIMIT = 20000

local function expandBody(s)
  local pos = utf8.offset(s, DISPLAY_LIMIT + 1)
  if not pos then return s, false end
  return s:sub(1, pos - 1), true
end

local function keywords(q)
  local out = {}
  for kw in tostring(q or ""):lower():gmatch("%S+") do out[#out + 1] = kw end
  return out
end

local function decodePaths(json)
  if type(json) ~= "string" or json == "" then return {} end
  local ok, paths = pcall(hs.json.decode, json)
  if ok and type(paths) == "table" then return paths end
  return {}
end

local function baseName(p)
  return p:match("([^/]+)/*$") or p
end

local function anyExists(paths)
  for _, p in ipairs(paths) do
    if hs.fs.attributes(p) then return true end
  end
  return false
end

local function fileLabel(paths)
  if #paths == 0 then return "文件已不存在" end
  if #paths == 1 then return baseName(paths[1]) end
  local names = {}
  for i = 1, math.min(3, #paths) do names[i] = baseName(paths[i]) end
  local suffix = #paths > 3 and "等" or ""
  return #paths .. " 个文件\u{00A0}\u{00A0}" .. table.concat(names, "、") .. suffix
end

local function toast(text)
  if wv and pageReady then
    local ok, err = pcall(function()
      wv:evaluateJavaScript("window.toast && window.toast(" .. hs.json.encode(text) .. ")")
    end)
    if not ok then log.e("toast failed: " .. tostring(err)) end
  end
end

local function buildPayload()
  local gen = db.generation()
  local kw = currentKind == "image" and {} or keywords(currentQuery)
  local rows = db.searchDisplay(kw, nil, currentKind)
  local payload = {
    items = {},
    total = db.count(kw, currentKind),
    query = currentKind == "image" and "" or currentQuery,
    kind = currentKind,
  }
  for _, r in ipairs(rows) do
    local id = tonumber(r.id)
    local kind = r.kind or "text"
    local entry = {
      id = id,
      kind = kind,
      src = r.src_name or "未知",
      ts = tonumber(r.created_at),
    }
    if kind == "image" then
      if r.thumb and not sentThumbs[id] then entry.thumb = r.thumb end
    elseif kind == "file" then
      local paths = decodePaths(r.paths)
      entry.body = fileLabel(paths)
      entry.missing = not anyExists(paths)
    else
      entry.body = clipBody(r.body or "")
    end
    payload.items[#payload.items + 1] = entry
  end
  return payload, gen
end

local function markThumbs(payload)
  for _, it in ipairs(payload.items) do
    if it.thumb then sentThumbs[it.id] = true end
  end
end

-- 只有 JS 回调确认执行过，才把 lastGen 记为最新，避免隐藏窗口被 WebKit
-- 节流导致「以为预渲染好了、实际没跑」而显示旧内容
local function markIfCurrent(gen, query, kind)
  if db.generation() == gen and currentQuery == query and currentKind == kind then
    lastGen, lastQuery, lastKind = gen, query, kind
  end
end

local function sendItems()
  if not (wv and pageReady) then return end
  local payload, gen = buildPayload()
  local q, k = currentQuery, currentKind
  local ok, err = pcall(function()
    wv:evaluateJavaScript("window.render(" .. hs.json.encode(payload) .. ")", function()
      markIfCurrent(gen, q, k)
      markThumbs(payload)
    end)
  end)
  if not ok then log.e("render failed: " .. tostring(err)) end
end

local function evalPrepareForShow(payload, gen)
  local ok, err = pcall(function()
    wv:evaluateJavaScript("window.prepareForShow(" .. hs.json.encode(payload) .. ")", function()
      markIfCurrent(gen, "", "all")
      markThumbs(payload)
    end)
  end)
  if not ok then log.e("prepare failed: " .. tostring(err)) end
end

-- 复制/删除后趁面板还藏着就把下一屏渲染好，⌘B 时只负责显示
local refreshTimer

local function cancelPendingPrepare()
  if refreshTimer then
    refreshTimer:stop()
    refreshTimer = nil
  end
end

local function prepareHidden()
  if not (wv and pageReady) or visible then return end
  if db.generation() == lastGen and lastQuery == "" and lastKind == "all" then return end
  local payload, gen = buildPayload()
  local ok, err = pcall(function()
    wv:evaluateJavaScript("window.prepare(" .. hs.json.encode(payload) .. ")", function()
      if not visible then
        markIfCurrent(gen, "", "all")
        markThumbs(payload)
      end
    end)
  end)
  if not ok then log.e("prepare failed: " .. tostring(err)) end
end

local function onDbChange()
  if visible then
    sendItems()
    return
  end
  if not pageReady then return end
  cancelPendingPrepare()
  refreshTimer = hs.timer.doAfter(0.15, function()
    refreshTimer = nil
    prepareHidden()
  end)
end

local function applyFontScale()
  if wv then
    wv:evaluateJavaScript("window.setFontScale(" .. tostring(fontScale) .. ")")
  end
end

local function focusSearch()
  if wv then
    wv:evaluateJavaScript("window.focusSearch && window.focusSearch()")
  end
end

local dragTap, dragOrigin, dragFrame

local function stopDrag(save)
  if dragTap then
    dragTap:stop()
    dragTap = nil
  end
  if save and wv then
    local f = wv:frame()
    lastFrame = { x = f.x, y = f.y, w = f.w, h = f.h }
    hs.settings.set("ClipHistory.panelFrame", lastFrame)
  end
  dragOrigin = nil
  dragFrame = nil
end

local function startDrag(px, py)
  if not visible or not wv then return end
  stopDrag(false)
  local f = wv:frame()
  if px and py then
    dragOrigin = { x = f.x + px, y = f.y + py }
  else
    local p = hs.mouse.absolutePosition()
    dragOrigin = { x = p.x, y = p.y }
  end
  dragFrame = { x = f.x, y = f.y, w = f.w, h = f.h }
  local dragMoved = false
  dragTap = hs.eventtap.new({
    hs.eventtap.event.types.leftMouseDragged,
    hs.eventtap.event.types.leftMouseUp,
  }, function(e)
    if e:getType() == hs.eventtap.event.types.leftMouseUp then
      stopDrag(dragMoved)
      if dragMoved and wv then
        wv:evaluateJavaScript("window.suppressClick && window.suppressClick()")
      end
      return false
    end
    local q = e:location()
    local dx, dy = q.x - dragOrigin.x, q.y - dragOrigin.y
    if not dragMoved then
      if math.abs(dx) < 4 and math.abs(dy) < 4 then return true end
      dragMoved = true
    end
    wv:frame({
      x = dragFrame.x + dx,
      y = dragFrame.y + dy,
      w = dragFrame.w,
      h = dragFrame.h,
    })
    return true
  end)
  dragTap:start()
end

local function cancelDelayed()
  if hideTimer then hideTimer:stop(); hideTimer = nil end
  if pasteTimer then pasteTimer:stop(); pasteTimer = nil end
  pasteScheduled = false
end

local function hide(restoreFocus)
  if not visible then return end
  cancelDelayed()
  stopDrag(false)
  visible = false
  currentQuery = ""
  currentKind = "all"
  focusedOnce = false
  pendingFocus = false
  if wv then wv:hide() end
  if restoreFocus and targetBundle then
    local app = hs.application.get(targetBundle)
    if app then app:activate() end
  end
end

local function setText(body)
  local ok = hs.pasteboard.setContents(body)
  if ok then capture.markSelfWrite() end
  return ok
end

local function setImage(item)
  if not (item.data and item.uti) then return false end
  local ok = hs.pasteboard.writeDataForUTI(nil, item.uti, item.data, false)
  if ok then capture.markSelfWrite() end
  return ok
end

local function existingPaths(item)
  local paths = decodePaths(item.paths)
  local exist = {}
  for _, p in ipairs(paths) do
    if hs.fs.attributes(p) then exist[#exist + 1] = p end
  end
  return paths, exist
end

local function setFiles(paths)
  if #paths == 0 then return false end
  local urls = {}
  for _, p in ipairs(paths) do urls[#urls + 1] = hs.sharing.fileURL(p) end
  local ok = hs.pasteboard.writeObjects(urls)
  if ok then capture.markSelfWrite() end
  return ok
end

local function recopyItem(item)
  local bundle, name = targetBundle, nil
  if bundle then
    local app = hs.application.get(bundle)
    if app then name = app:name() end
  end
  db.recopy(item.id, bundle or item.src_bundle, name or item.src_name)
end

local function copyItem(id)
  local item = db.get(id)
  if not item then return end
  local kind = item.kind or "text"

  if kind == "text" then
    if not setText(item.body) then toast("写入剪贴板失败"); return end
    recopyItem(item)
    hide(true)
  elseif kind == "image" then
    if not setImage(item) then toast("写入剪贴板失败"); return end
    recopyItem(item)
    hide(true)
  elseif kind == "file" then
    local paths, exist = existingPaths(item)
    if #exist == 0 then toast("文件已不存在"); return end
    if not setFiles(exist) then toast("写入剪贴板失败"); return end
    recopyItem(item)
    if #exist < #paths then
      toast(string.format("已复制 %d/%d 个文件（%d 个已不存在）", #exist, #paths, #paths - #exist))
      hideTimer = hs.timer.doAfter(1.8, function()
        hideTimer = nil
        hide(true)
      end)
    else
      hide(true)
    end
  end
end

-- hs.timer.doAfter 返回的 timer 必须保留引用，否则会被 GC 回收、回调不执行
local function schedulePaste(fn, delay)
  if pasteTimer then pasteTimer:stop() end
  pasteTimer = hs.timer.doAfter(delay, function()
    pasteTimer = nil
    fn()
  end)
end

local function performPaste()
  pasteScheduled = false
  if not visible then return end
  local target = targetBundle and hs.application.get(targetBundle) or nil
  hide(false)
  if not target then return end

  target:activate()
  local deadline = hs.timer.secondsSinceEpoch() + config.pasteFocusTimeout
  local function attempt()
    if visible then return end
    local front = hs.application.frontmostApplication()
    if front and front:bundleID() == targetBundle then
      hs.eventtap.keyStroke({ "cmd" }, "v", 0, target)
    elseif hs.timer.secondsSinceEpoch() < deadline then
      schedulePaste(attempt, 0.03)
    end
  end
  schedulePaste(attempt, 0.02)
end

local function pasteItem(id)
  if pasteScheduled then return end
  local item = db.get(id)
  if not item then return end
  local kind = item.kind or "text"

  if kind == "text" then
    setText(item.body)
    recopyItem(item)
    performPaste()
  elseif kind == "image" then
    if not setImage(item) then toast("写入剪贴板失败"); return end
    recopyItem(item)
    performPaste()
  elseif kind == "file" then
    local paths, exist = existingPaths(item)
    if #exist == 0 then toast("文件已不存在"); return end
    if not setFiles(exist) then toast("写入剪贴板失败"); return end
    recopyItem(item)
    if #exist < #paths then
      toast(string.format("已粘贴 %d/%d 个文件（%d 个已不存在）", #exist, #paths, #paths - #exist))
      pasteScheduled = true
      pasteTimer = hs.timer.doAfter(1.8, function()
        pasteTimer = nil
        performPaste()
      end)
    else
      performPaste()
    end
  end
end

local function onMessage(msg)
  local body = type(msg) == "table" and (msg.body or msg) or nil
  if type(body) ~= "table" then return end
  local t = body.type
  if t == "ready" then
    pageReady = true
    sendItems()
    applyFontScale()
    if visible then focusSearch() end
  elseif t == "search" then
    if currentKind ~= "image" then
      currentQuery = tostring(body.q or "")
      sendItems()
    end
  elseif t == "filter" then
    currentKind = tostring(body.kind or "all")
    if currentKind == "image" then currentQuery = "" end
    sendItems()
  elseif t == "expand" then
    local item = db.get(body.id)
    if item and (item.kind or "text") == "text" and wv then
      local text, truncated = expandBody(item.body)
      wv:evaluateJavaScript("window.expand(" .. hs.json.encode({
        id = tonumber(item.id),
        body = text,
        truncated = truncated,
      }) .. ")")
    end
  elseif t == "font-scale" then
    fontScale = tonumber(body.value) or 1
    hs.settings.set("ClipHistory.fontScale", fontScale)
  elseif t == "drag-start" then
    startDrag(tonumber(body.x), tonumber(body.y))
  elseif t == "delete" then
    db.delete(body.id)
  elseif t == "copy" then
    copyItem(body.id)
  elseif t == "paste" then
    pasteItem(body.id)
  elseif t == "close" then
    hide(true)
  end
end

local function create()
  sentThumbs = {}
  lastGen, lastQuery, lastKind = nil, nil, nil
  uc = hs.webview.usercontent.new("cliphistory")
  uc:setCallback(onMessage)

  wv = hs.webview.new({ 0, 0, config.panelWidth, config.panelHeight }, { developerExtrasEnabled = true }, uc)
  wv:windowStyle({ "borderless" })
  wv:level(hs.drawing.windowLevels.floating)
  wv:behaviorAsLabels({ "moveToActiveSpace", "fullScreenAuxiliary" })
  wv:allowTextEntry(true)
  wv:deleteOnClose(false)
  wv:transparent(true)
  wv:windowCallback(function(action, _, state)
    if action == "focusChange" then
      if state then
        focusedOnce = true
        if pendingFocus then
          pendingFocus = false
          focusSearch()
        end
      elseif visible and focusedOnce then
        hide(false)
      end
    end
  end)
  pageReady = false
  wv:url("file://" .. UI_PATH)
end

local wakeWatcher
local unsubscribe

function M.start()
  if wakeWatcher then return end
  hsApp = hs.application.get("Hammerspoon")
  create()
  unsubscribe = db.onChange(onDbChange)
  wakeWatcher = hs.caffeinate.watcher.new(function(event)
    if event == hs.caffeinate.watcher.systemDidWake and visible then
      hide(false)
    end
  end)
  wakeWatcher:start()
end

function M.stop()
  cancelPendingPrepare()
  if unsubscribe then
    unsubscribe()
    unsubscribe = nil
  end
  cancelDelayed()
  stopDrag(false)
  if wakeWatcher then
    wakeWatcher:stop()
    wakeWatcher = nil
  end
  if wv then
    wv:delete()
    wv = nil
  end
  sentThumbs = {}
  pageReady = false
  visible = false
  focusedOnce = false
  pendingFocus = false
  pasteScheduled = false
  lastGen, lastQuery, lastKind = nil, nil, nil
end

local function framesEqual(a, b)
  return a and b and a.x == b.x and a.y == b.y and a.w == b.w and a.h == b.h
end

local function restoreFrame()
  local screen = targetScreen()
  local sf = screen:fullFrame()
  local saved = hs.settings.get("ClipHistory.panelFrame")
  if type(saved) == "table" and saved.x and saved.y and saved.w and saved.h then
    local cx, cy = saved.x + saved.w / 2, saved.y + saved.h / 2
    if cx >= sf.x and cx < sf.x + sf.w and cy >= sf.y and cy < sf.y + sf.h then
      return saved
    end
  end
  return panelFrameOn(screen)
end

function M.show()
  if not wv then create() end
  cancelPendingPrepare()
  cancelDelayed()
  local front = hs.application.frontmostApplication()
  targetBundle = front and front:bundleID()

  currentQuery = ""
  currentKind = "all"
  focusedOnce = false
  pendingFocus = true

  local f = restoreFrame()
  if not framesEqual(f, lastFrame) then
    wv:frame(f)
    lastFrame = f
  end

  -- 先触发激活（异步完成），后面的准备/显示与它重叠，键盘焦点更早到位
  if not hsApp then hsApp = hs.application.get("Hammerspoon") end
  if hsApp then hsApp:activate() end

  if pageReady then
    if db.generation() ~= lastGen or lastQuery ~= "" or lastKind ~= "all" then
      local payload, gen = buildPayload()
      evalPrepareForShow(payload, gen)
    else
      wv:evaluateJavaScript("window.prepareEmpty()")
    end
  end

  wv:show()
  wv:bringToFront()
  visible = true
end

function M.hide()
  hide(true)
end

function M.toggle()
  if visible then hide(true) else M.show() end
end

function M.isVisible()
  return visible
end

function M.refresh()
  if visible then sendItems() end
end

function M.frame()
  if wv then return wv:frame() end
end

return M
