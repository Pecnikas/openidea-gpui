# Temporary (cloud-tests/ci-lane): the JDKs the runner has. Prints only.
"== hostedtoolcache"
Get-ChildItem 'C:\hostedtoolcache\windows' -Directory -Filter 'Java_*' -ErrorAction SilentlyContinue | ForEach-Object { Get-ChildItem $_.FullName -Directory | ForEach-Object { $_.FullName } }
"== Program Files"
foreach ($d in 'Java', 'Eclipse Adoptium', 'Microsoft') { Get-ChildItem "C:\Program Files\$d" -Directory -ErrorAction SilentlyContinue | ForEach-Object { $_.FullName } }
"== JAVA_HOME* env"
Get-ChildItem Env: | Where-Object Name -like 'JAVA_HOME*' | ForEach-Object { "$($_.Name)=$($_.Value)" }
"== registry"
foreach ($k in 'JavaSoft', 'Eclipse Adoptium', 'Microsoft\JDK') {
    $path = "HKLM:\SOFTWARE\$k"
    "-- $path"
    Get-ChildItem $path -Recurse -ErrorAction SilentlyContinue | ForEach-Object {
        $p = Get-ItemProperty $_.PSPath
        $vals = $p.PSObject.Properties | Where-Object { $_.Name -in 'JavaHome', 'Path', 'InstallationPath', 'CurrentVersion' } | ForEach-Object { "$($_.Name)=$($_.Value)" }
        if ($vals) { "$($_.Name): " + ($vals -join '; ') }
    }
}
"== java on PATH"
Get-Command java -All -ErrorAction SilentlyContinue | ForEach-Object Source
