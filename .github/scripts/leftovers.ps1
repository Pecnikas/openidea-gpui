# Temporary (cloud-tests/ci-lane): print and stop the processes that started after $Since (UTC, ISO 8601).
param([string]$Since)
$since = [DateTime]::Parse($Since).ToUniversalTime()
$all = Get-CimInstance Win32_Process
$skip = @{}
$id = $PID
while ($id) { $skip[[int]$id] = $true; $id = ($all | Where-Object ProcessId -eq $id).ParentProcessId }
$ignore = 'conhost.exe', 'pwsh.exe', 'powershell.exe', 'bash.exe', 'sh.exe', 'cat.exe', 'tee.exe', 'WmiPrvSE.exe', 'git.exe', 'sleep.exe'
$left = $all | Where-Object { $_.CreationDate.ToUniversalTime() -gt $since -and -not $skip[[int]$_.ProcessId] -and $ignore -notcontains $_.Name }
foreach ($p in $left) {
    "left over: {0} pid={1} parent={2} cmd={3}" -f $p.Name, $p.ProcessId, $p.ParentProcessId, ([string]$p.CommandLine).Substring(0, [Math]::Min(300, ([string]$p.CommandLine).Length))
}
foreach ($p in $left) { Stop-Process -Id $p.ProcessId -Force -ErrorAction SilentlyContinue }
if (-not $left) { "no processes left over" }
