-- lua hello.lua a b
local sum = 0
for i = 1, 100 do sum = sum + i end
print(("Hello from %s on OS/2: %d (%d arguments)"):format(_VERSION, sum, #arg))

-- What a command prints, and a module written in C (BUILD.CMD makes it).
local p <close> = io.popen("ver")
print("ver says:" .. p:read("a"):gsub("%s+", " "))

local ok, os2 = pcall(require, "os2info")
if ok then
  print(("os2info.DLL: OS/2 %d.%d, boot drive %s"):format(os2.version()))
else
  print("os2info.DLL is not built: see os2info.c")
end
