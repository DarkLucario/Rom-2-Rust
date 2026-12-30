# Run through powershell.exe -NoProfile -STA -File launcher.ps1 -SelfTest
if (!$SelfTest) { throw 'Use launcher.ps1 -SelfTest' }
$scratch = Join-Path ([IO.Path]::GetTempPath()) ('Rom2Rust UI ' + [guid]::NewGuid())
[IO.Directory]::CreateDirectory($scratch) | Out-Null
function Assert-Launcher($condition, $why) {
    if (!$condition) { throw "$why ($($Summary.Text) - $($Detail.Text))" }
}
function Wait-LauncherTest {
    Assert-Launcher ($null -ne $script:jobProcess) 'The conversion did not start'
    Assert-Launcher (!$StartJob.IsEnabled) 'Duplicate launches possible'
    Assert-Launcher ($script:jobProcess.WaitForExit(15000)) 'Test process timed out'
    Update-LauncherRun
    Assert-Launcher $StartJob.IsEnabled 'Start button was not restored'
}
try {
    if ($Preview) {
        $view = $window.Content
        $view.Measure([Windows.Size]::new(764,635))
        $view.Arrange([Windows.Rect]::new(0,0,764,635))
        $view.UpdateLayout()
        $bitmap = [Windows.Media.Imaging.RenderTargetBitmap]::new(764,635,96,96,[Windows.Media.PixelFormats]::Pbgra32)
        $bitmap.Render($view)
        $encoder = [Windows.Media.Imaging.PngBitmapEncoder]::new()
        $encoder.Frames.Add([Windows.Media.Imaging.BitmapFrame]::Create($bitmap))
        $stream = [IO.File]::Create($Preview)
        try { $encoder.Save($stream) } finally { $stream.Dispose() }
    }
    $homeFolder = $scratch
    Assert-Launcher (!$StartJob.IsEnabled) 'Missing game accepted'
    $inputFile = Join-Path $scratch 'Test (EU) & More.zip'
    [IO.File]::WriteAllText($inputFile,'invalid archive')
    Set-LauncherSource $inputFile
    Assert-Launcher ($script:project -eq "$scratch\Test-More-Rust") 'Incorrect suggested path'
    Start-LauncherRun
    Wait-LauncherTest
    Assert-Launcher ($JobState.Text -eq 'ATTENTION' -and $Detail.Text -and !$Report.IsEnabled) 'Archive error lost'
    # Stand-in for the CLI to exercise quoted arguments, duplicate handling and report links.
    $exe = Join-Path $scratch 'test runner.exe'
    Add-Type -OutputAssembly $exe -OutputType ConsoleApplication -TypeDefinition @'
using System;
using System.IO;
public class TestConversion {
    public static int Main(string[] a) {
        if (a.Length < 3 || a[0] != "convert" || !File.Exists(a[1])) return 2;
        string dest = Path.Combine(Path.GetDirectoryName(a[1]), "Ready to resume");
        if (File.Exists(Path.Combine(dest,"simulate-block"))) { Console.Error.WriteLine("worker failed (os error 225)"); return 1; }
        if (dest != a[2] && a.Length == 3) { Console.Error.WriteLine("This ROM has a project already: " + dest); return 1; }
        if (dest != a[2] || a.Length != 4 || a[3] != "--no-apk") return 2;
        Directory.CreateDirectory(Path.Combine(dest,"rom"));
        Directory.CreateDirectory(Path.Combine(dest,"cards"));
        File.WriteAllText(Path.Combine(dest,"cards","PROGRESS.html"),"");
        File.WriteAllText(Path.Combine(dest,"REPORT.md"),"# Test\n\nPlayback needs attention.\n");
        return 1;
    }
}
'@
    Start-LauncherRun
    Wait-LauncherTest
    Assert-Launcher ($JobState.Text -eq 'FOUND') 'Existing project not detected'
    Assert-Launcher ($window.FindName('BuildApk').IsChecked) 'APK generation should default to enabled'
    $window.FindName('BuildApk').IsChecked = $false
    Start-LauncherRun
    Wait-LauncherTest
    Assert-Launcher ($JobState.Text -eq 'ATTENTION') 'Failed playback shown as successful'
    Assert-Launcher ($ProgressPage.IsEnabled -and $Report.IsEnabled -and $Summary.Text -eq 'Playback needs attention.') 'Report or playback status missing'
    [IO.File]::WriteAllText((Join-Path $script:project 'simulate-block'),'')
    Start-LauncherRun
    Wait-LauncherTest
    Assert-Launcher ($Summary.Text -eq 'Security software blocked a file' -and $Detail.Text -match 'Protection history') 'Security block lost'
    'PASS: security block, WPF, file selection, actual invalid ZIP, quoted paths, duplicate, resume, playback status and links'
} finally {
    $timer.Stop()
    $full = [IO.Path]::GetFullPath($scratch)
    if ((Split-Path -Leaf $full) -match '^Rom2Rust UI [a-f0-9-]{36}$' -and (Split-Path -Parent $full) -eq [IO.Path]::GetTempPath().TrimEnd('\')) {
        Remove-Item -LiteralPath $full -Recurse -Force
    }
}
