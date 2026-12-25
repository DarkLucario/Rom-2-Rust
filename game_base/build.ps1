# Builds the APK.   .\build.ps1            build
#                   .\build.ps1 -Install   build, then install and start it on the connected device
#                   .\build.ps1 -Test      run the tests on this PC first
param([switch]$Install, [switch]$Test)
$ErrorActionPreference = 'Stop'
Set-Location $PSScriptRoot
function Run($what) { & $what; if ($LASTEXITCODE) { throw "Failed: $what" } }
function Newest($folder, $needs) {
    $found = Get-ChildItem $folder -Directory | Where-Object { Test-Path (Join-Path $_.FullName $needs) } |
        Sort-Object { [version](($_.Name -replace '^android-', '' -replace '[^0-9.].*$', '') + '.0') } | Select-Object -Last 1
    if (-not $found) { throw "Nothing usable in $folder. Install it with Android Studio's SDK Manager." }
    $found.FullName
}

$sdk = if ($env:ANDROID_HOME) { $env:ANDROID_HOME } else { "$env:LOCALAPPDATA\Android\Sdk" }
$tools = Newest "$sdk\build-tools" 'aapt2.exe'
$platform = Join-Path (Newest "$sdk\platforms" 'android.jar') 'android.jar'
$env:ANDROID_NDK_HOME = Newest "$sdk\ndk" 'source.properties'
$name = ((Select-String Cargo.toml -Pattern '^name = "(.+)"' | Select-Object -First 1).Matches[0].Groups[1].Value) -replace '-', '_'

if ($Test) { Run { cargo test } }
Run { cargo ndk -t arm64-v8a -P 28 build --release --lib }

$work = 'target\apk'
if (Test-Path $work) { Remove-Item $work -Recurse -Force }
New-Item -ItemType Directory "$work\classes", "$work\lib\arm64-v8a", 'out' -Force | Out-Null
Copy-Item "target\aarch64-linux-android\release\lib$name.so" "$work\lib\arm64-v8a\"
Run { javac -nowarn -source 11 -target 11 '-Xlint:-options' -classpath $platform -d "$work\classes" (Get-ChildItem android\java -Recurse -Filter *.java).FullName }
Run { & "$tools\d8.bat" --release --min-api 28 --lib $platform --output $work (Get-ChildItem "$work\classes" -Recurse -Filter *.class).FullName }
Run { & "$tools\aapt2.exe" link -I $platform --manifest android\AndroidManifest.xml -o "$work\base.apk" }

# 0 = store without compression: Android loads the library straight from the APK. (.NET's NoCompression still marks it as compressed.)
Run { jar --update --file "$work\base.apk" --no-manifest --no-compress -C $work classes.dex -C $work "lib/arm64-v8a/lib$name.so" }
Run { & "$tools\zipalign.exe" -f -P 16 4 "$work\base.apk" "$work\aligned.apk" }
Run { & "$tools\zipalign.exe" -c -P 16 4 "$work\aligned.apk" }
# Signed with Android's debug key. For a release, use your own key: an update must carry the same one.
$key = "$HOME\.android\debug.keystore"
if (-not (Test-Path $key)) { throw "No debug key at $key. Building any app once in Android Studio makes it." }
Run { & "$tools\apksigner.bat" sign --ks $key --ks-pass pass:android --out "out\$name.apk" "$work\aligned.apk" }
Write-Host "Built out\$name.apk ($([math]::Round((Get-Item "out\$name.apk").Length / 1KB)) KB)" -ForegroundColor Green

if ($Install) {
    $adb = "$sdk\platform-tools\adb.exe"
    $package = ([xml](Get-Content android\AndroidManifest.xml)).manifest.package
    Run { & $adb install -r "out\$name.apk" }
    Run { & $adb shell am start -n "$package/rom2rust.game.GameActivity" }
    Write-Host "Follow its messages with:  adb logcat -s game"
}
