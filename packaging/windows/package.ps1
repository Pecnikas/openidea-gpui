# After cargo build --release --locked -p ide-gpui, run pwsh packaging/windows/package.ps1.
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path "$PSScriptRoot/../..").Path
$target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { "$root/target" }
$binary = "$target/release/openidea-gpui.exe"
if (!(Test-Path -LiteralPath $binary -PathType Leaf)) { throw "Missing $binary" }
$manifest = Get-Content -LiteralPath "$root/crates/ide-gpui/Cargo.toml" -Raw
if ($manifest -notmatch '(?m)^version\s*=\s*"([0-9]+\.[0-9]+\.[0-9]+[-.a-zA-Z0-9]*)"') {
    throw "Cannot read ide-gpui version"
}
$version = $Matches[1]

Add-Type @'
using System;
using System.Runtime.InteropServices;
public static class ExeIcon {
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    static extern IntPtr LoadLibraryEx(string path, IntPtr file, uint flags);
    [DllImport("kernel32.dll")] static extern bool FreeLibrary(IntPtr module);
    [DllImport("kernel32.dll", EntryPoint = "FindResourceW")]
    static extern IntPtr FindResource(IntPtr module, IntPtr name, IntPtr type);
    [DllImport("kernel32.dll")] static extern IntPtr LoadResource(IntPtr module, IntPtr resource);
    [DllImport("kernel32.dll")] static extern IntPtr LockResource(IntPtr data);
    // The widths in icon group 1 of an executable: GPUI loads that resource for its windows. Empty without it.
    public static int[] Sizes(string path) {
        var module = LoadLibraryEx(path, IntPtr.Zero, 0x22); // as a data file and an image resource
        if (module == IntPtr.Zero) throw new System.ComponentModel.Win32Exception();
        try {
            var group = FindResource(module, (IntPtr)1, (IntPtr)14); // RT_GROUP_ICON
            if (group == IntPtr.Zero) return new int[0];
            var data = LockResource(LoadResource(module, group));
            var sizes = new int[Marshal.ReadInt16(data, 4)];
            for (var i = 0; i < sizes.Length; i++) {
                var width = Marshal.ReadByte(data, 6 + 14 * i);
                sizes[i] = width == 0 ? 256 : width;
            }
            return sizes;
        } finally { FreeLibrary(module); }
    }
}
'@
$icon = [ExeIcon]::Sizes($binary) -join ' '
if ($icon -ne '16 20 24 32 40 48 64 128 256') { throw "The icon of $binary has the sizes '$icon'" }
$info = (Get-Item -LiteralPath $binary).VersionInfo
if ($info.ProductName -ne 'OpenIDEA GPUI' -or $info.ProductVersion -ne $version -or $info.FileVersion -ne $version) {
    throw "$binary says it is '$($info.ProductName)' $($info.ProductVersion), file version $($info.FileVersion)"
}
Write-Host "Verified the icon and version $version of $binary"

$name = "OpenIDEA-GPUI-$version-windows-x86_64.zip"
$out = "$root/dist/$name"
$stage = New-Item -ItemType Directory -Path (Join-Path ([IO.Path]::GetTempPath()) ([guid]::NewGuid()))
try {
    $app = New-Item -ItemType Directory -Path "$stage/openidea-gpui-$version"
    Copy-Item -LiteralPath $binary, "$root/LICENSE", "$root/NOTICE", "$root/THIRD_PARTY_LICENSES.md" -Destination $app
    New-Item -ItemType Directory -Force -Path "$root/dist" | Out-Null
    Compress-Archive -LiteralPath $app.FullName -DestinationPath $out -Force
    $hash = (Get-FileHash -LiteralPath $out -Algorithm SHA256).Hash.ToLowerInvariant()
    Set-Content -LiteralPath "$out.sha256" -Encoding ascii -Value "$hash  $name"
    Write-Host "Built $out"
} finally {
    Remove-Item -LiteralPath $stage.FullName -Recurse -Force
}
