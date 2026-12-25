-- Sample SIXM P1.3 Lua 5.4 Resource (sandboxed)
sixm.on("on_connect", function(payload)
    local adapter = payload.adapter_name or "client"
    sixm.send_chat("Welcome to Vice City RP! Connected via " .. adapter)
    sixm.emit("welcome_banner", { adapter = adapter, status = "online" })
end)
