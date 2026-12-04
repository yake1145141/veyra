# Veyra 管理员 IP 上报：把本机当前公网 IP 写进服务器的 SSH 白名单
# 用法：powershell -ExecutionPolicy Bypass -File admin-ip-beacon.ps1
param(
    [string]$Url = "http://SERVER:8787/update?token=TOKEN"
)
try {
    $r = Invoke-WebRequest -Uri $Url -UseBasicParsing -TimeoutSec 15
    $j = $r.Content | ConvertFrom-Json
    Write-Output ("{0} 已放行 IP: {1}" -f (Get-Date -Format 'HH:mm:ss'), ($j.allowed -join ', '))
} catch {
    Write-Output ("{0} 上报失败: {1}" -f (Get-Date -Format 'HH:mm:ss'), $_.Exception.Message)
}