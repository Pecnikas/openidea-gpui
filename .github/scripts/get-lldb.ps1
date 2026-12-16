# Temporary (cloud-tests/ci-lane): lldb from the official LLVM installer (the msvc tar.xz archives hold no lldb)
# into C:\lldb\<version>: bin\lldb*, bin\liblldb*, bin\python*, lib\site-packages. Never fails the step.
param([string]$Version)
$dir = "C:\lldb\$Version"
$tmp = Join-Path $env:RUNNER_TEMP "llvm-$Version"
$base = "https://github.com/llvm/llvm-project/releases/download/llvmorg-$Version"
try {
    New-Item -ItemType Directory -Force $dir, $tmp | Out-Null
    $sevenZip = 'C:\Program Files\7-Zip\7z.exe'
    $exe = "$tmp\LLVM-$Version-win64.exe"
    curl.exe -sSLf -o $exe "$base/LLVM-$Version-win64.exe"
    if ($LASTEXITCODE -eq 0) {
        & $sevenZip x $exe "-o$dir" -y '-ir!bin\lldb*' '-ir!bin\liblldb*' '-ir!bin\python*' '-ir!lib\site-packages\*' | Select-Object -Last 3
    } else {
        "$Version : no installer exe, trying the msi"
        $msi = "$tmp\LLVM-$Version-win64.msi"
        curl.exe -sSLf -o $msi "$base/LLVM-$Version-win64.msi"
        if ($LASTEXITCODE -ne 0) { throw "no msi either (curl $LASTEXITCODE)" }
        Start-Process msiexec -ArgumentList "/a `"$msi`" /qn TARGETDIR=`"$tmp\admin`"" -Wait
        $bin = (Get-ChildItem "$tmp\admin" -Recurse -Filter lldb-dap.exe | Select-Object -First 1).Directory
        if ($bin) {
            New-Item -ItemType Directory -Force "$dir\bin" | Out-Null
            Get-ChildItem $bin.FullName | Where-Object { $_.Name -like 'lldb*' -or $_.Name -like 'liblldb*' -or $_.Name -like 'python*' } | Copy-Item -Destination "$dir\bin"
            $site = Join-Path $bin.Parent.FullName 'lib\site-packages'
            if (Test-Path $site) { New-Item -ItemType Directory -Force "$dir\lib" | Out-Null; Copy-Item $site "$dir\lib" -Recurse }
        }
    }
    $kept = @(Get-ChildItem $dir -Recurse -File)
    "$Version : kept $($kept.Count) files; bin: " + ((Get-ChildItem "$dir\bin" -ErrorAction SilentlyContinue | ForEach-Object Name) -join ' ')
    if ($kept.Count -eq 0) {
        "$Version : nothing kept, first 30 members of the installer:"
        if (Test-Path $exe) { & $sevenZip l $exe | Select-Object -First 40 }
        elseif (Test-Path "$tmp\admin") { Get-ChildItem "$tmp\admin" -Recurse -File | Select-Object -First 30 -ExpandProperty FullName }
    }
} catch {
    "$Version : failed: $_"
} finally {
    Remove-Item $tmp -Recurse -Force -ErrorAction SilentlyContinue
}
exit 0
