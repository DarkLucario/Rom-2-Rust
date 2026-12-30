param([switch]$SelfTest, [string]$Preview)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName PresentationFramework, PresentationCore, WindowsBase, System.Windows.Forms
# Give this process its own AppUserModelID so the Windows taskbar shows the Rom-2-Rust icon instead of PowerShell's.
try {
    Add-Type -Namespace Rom2RustWin -Name Shell -MemberDefinition '[DllImport("shell32.dll", CharSet = CharSet.Unicode)] public static extern int SetCurrentProcessExplicitAppUserModelID(string appID);' -ErrorAction Stop
    [Rom2RustWin.Shell]::SetCurrentProcessExplicitAppUserModelID('Rom2Rust.Launcher') | Out-Null
} catch { }
$root = $PSScriptRoot
$exe = Join-Path $root 'rust\target\release\rom2rust.exe'
$logoIco = Join-Path $root 'assets\rom2rust-logo.ico'
$themePref = Join-Path $env:LOCALAPPDATA 'Rom2Rust\theme.txt'
$homeFolder = Join-Path $HOME 'AndroidStudioProjects'
if (!(Test-Path -LiteralPath $homeFolder -PathType Container)) { $homeFolder = [Environment]::GetFolderPath('MyDocuments') }
$window = [Windows.Markup.XamlReader]::Parse((Get-Content -LiteralPath "$root\launcher.xaml" -Raw -Encoding UTF8))
if (Test-Path -LiteralPath $logoIco -PathType Leaf) {
    try { $window.Icon = [Windows.Media.Imaging.BitmapFrame]::Create([Uri]::new($logoIco)) } catch { }
}
foreach ($item in 'SourcePath','OutputPath','PickFile','PickFolder','StartJob','ProgressPage','Report','RunLog','Summary','Detail','AutoOpen','DropZone','JobState','Activity','ThemeToggle','ModeBadge','HeaderTimer','HeaderTimerDot','HeaderTimerBox','MenuView','ProgressView','ModelMode','ModelRow','ModelLabel','ModelId','BackToMenu','OpenBrowser','ProgressReport','PvDone','PvTotal','PvPct','PvSize','PvBlocked','PvGame','PvProject','PvTracker','PvBar','PvPlaySummary','PvPlaySteps','PvMaps','PvUpdated') {
    Set-Variable -Name $item -Value $window.FindName($item)
}
$script:jobProcess = $null
$OpenProject = $window.FindName('OpenProject')
$script:log = $null
$script:opened = $false
$script:project = ''
$script:recentReport = $false
$script:began = $null
$script:dark = $true
$script:lastTickStamp = ''
$script:lastBatchStamp = ''
$script:lastRunPoll = [DateTime]::MinValue
$script:lastCardPoll = [DateTime]::MinValue
$script:lastNowPoll = [DateTime]::MinValue

function Set-LauncherTheme([bool]$dark) {
    $script:dark = $dark
    $palette = if ($dark) {
        @{
            PageBg       = '#0A1424'; HeaderBg     = '#060E1B'; HeaderSubFg  = '#8FAAC9'; HeaderTagFg  = '#7EC0FF'
            CardBg       = '#122036'; CardBg2      = '#0E1A2D'; FooterBg     = '#0E1A2D'; BorderLine   = '#243A59'
            TextPrimary  = '#E6EFFA'; TextMuted    = '#8FAAC9'; TextInput    = '#BFD4EC'
            BtnBg        = '#1B304D'; BtnFg        = '#E6EFFA'; BtnSurfaceBg = '#162842'
            BtnAccentBg  = '#1F4B80'; BtnAccentFg  = '#FFFFFF'
            BtnPrimaryBg = '#2E7FF7'; BtnPrimaryFg = '#FFFFFF'
            BtnToggleBg  = '#162944'; BtnToggleFg  = '#B8D8FF'
            StateFg      = '#58A6FF'; DoneFg       = '#2FAE66'; WarnFg       = '#D99A1E'; BadFg = '#E0484A'; TodoFg = '#253752'
            TrackBg      = '#1E324F'; TrackFg      = '#2E7FF7'
        }
    } else {
        @{
            PageBg       = '#F2F6FB'; HeaderBg     = '#0D1E35'; HeaderSubFg  = '#A8C4E6'; HeaderTagFg  = '#7EC0FF'
            CardBg       = '#FFFFFF'; CardBg2      = '#F4F8FD'; FooterBg     = '#E2EBF6'; BorderLine   = '#C2D2E6'
            TextPrimary  = '#0D1E35'; TextMuted    = '#4B6480'; TextInput    = '#2C4563'
            BtnBg        = '#DFE9F5'; BtnFg        = '#0D1E35'; BtnSurfaceBg = '#FFFFFF'
            BtnAccentBg  = '#163256'; BtnAccentFg  = '#FFFFFF'
            BtnPrimaryBg = '#2B7FFF'; BtnPrimaryFg = '#FFFFFF'
            BtnToggleBg  = '#183254'; BtnToggleFg  = '#DCEBFF'
            StateFg      = '#1E5EA8'; DoneFg       = '#0A8A43'; WarnFg       = '#D98C00'; BadFg = '#DC3C3D'; TodoFg = '#CBD6E4'
            TrackBg      = '#C2D2E6'; TrackFg      = '#2B7FFF'
        }
    }
    foreach ($k in $palette.Keys) {
        [Windows.Media.Color]$color = [Windows.Media.ColorConverter]::ConvertFromString($palette[$k])
        $brush = [Windows.Media.SolidColorBrush]::new($color)
        $brush.Freeze()
        $window.Resources[$k] = $brush
    }
    $ThemeToggle.Content = if ($dark) { 'Light' } else { 'Dark' }
    if ($ProgressView.Visibility -eq 'Visible') { Update-ProgressView $true }
}
function Get-InitialDarkTheme {
    if ($env:ROM2RUST_THEME -eq 'dark') { return $true }
    if ($env:ROM2RUST_THEME -eq 'light') { return $false }
    if (Test-Path -LiteralPath $themePref -PathType Leaf) {
        $saved = (Get-Content -LiteralPath $themePref -Raw -ErrorAction SilentlyContinue).Trim().ToLowerInvariant()
        if ($saved -eq 'dark') { return $true }
        if ($saved -eq 'light') { return $false }
    }
    return $true # Default to dark blue theme to match progress.html and logo
}
function Update-ModelUi {
    $idx = $ModelMode.SelectedIndex
    if ($idx -eq 1) {
        $ModelRow.Visibility = 'Visible'
        $ModelLabel.Text = 'Local model ID:'
        if (!$ModelId.Text) { $ModelId.Text = 'qwen2.5-coder:32b' }
        $ModeBadge.Text = 'LOCAL   /   LLM'
    } elseif ($idx -eq 2) {
        $ModelRow.Visibility = 'Visible'
        $ModelLabel.Text = 'Cloud model ID:'
        if (!$ModelId.Text -or $ModelId.Text -eq 'qwen2.5-coder:32b') { $ModelId.Text = 'claude-sonnet-4' }
        $ModeBadge.Text = 'CLOUD   /   LLM'
    } else {
        $ModelRow.Visibility = 'Collapsed'
        $ModeBadge.Text = 'LOCAL   /   NO AI'
    }
}
Set-LauncherTheme (Get-InitialDarkTheme)
Update-ModelUi
$ModelMode.Add_SelectionChanged({ Update-ModelUi })
$ThemeToggle.Add_Click({
    Set-LauncherTheme (!$script:dark)
    if (!$SelfTest) {
        try {
            [IO.Directory]::CreateDirectory((Split-Path -LiteralPath $themePref)) | Out-Null
            Set-Content -LiteralPath $themePref -Value ($(if ($script:dark) { 'dark' } else { 'light' })) -NoNewline -Encoding UTF8
        } catch { }
    }
})

function Update-LiveTimer {
    if ($script:jobProcess -and $script:began) {
        $elapsed = (Get-Date) - $script:began
        $HeaderTimer.Text = if ($elapsed.TotalHours -ge 1) { $elapsed.ToString('hh\:mm\:ss') } else { $elapsed.ToString('mm\:ss') }
        $HeaderTimerDot.Fill = $window.Resources['DoneFg']
        $HeaderTimerBox.ToolTip = 'Conversion running since ' + $script:began.ToString('T')
    } elseif ($script:project -and (Test-Path -LiteralPath "$($script:project)\cards\.rom2rust\now.js" -PathType Leaf)) {
        try {
            $js = Get-Content -LiteralPath "$($script:project)\cards\.rom2rust\now.js" -Raw -Encoding UTF8
            $nowObj = $js -replace '^now\(','' -replace '\);?\s*$','' | ConvertFrom-Json
            if ($nowObj.step -or ($nowObj.cards -and $nowObj.cards.Count -gt 0)) {
                $dt = [DateTimeOffset]::Parse($nowObj.at).LocalDateTime
                $elapsed = (Get-Date) - $dt
                if ($elapsed.TotalSeconds -ge 0 -and $elapsed.TotalHours -lt 1) {
                    $HeaderTimer.Text = 'LIVE ' + $elapsed.ToString('mm\:ss')
                    $HeaderTimerDot.Fill = $window.Resources['DoneFg']
                    return
                }
            }
        } catch { }
        $HeaderTimerDot.Fill = [Windows.Media.SolidColorBrush]::new([Windows.Media.ColorConverter]::ConvertFromString('#6C88AA'))
        $HeaderTimer.Text = 'IDLE'
    } else {
        $HeaderTimerDot.Fill = [Windows.Media.SolidColorBrush]::new([Windows.Media.ColorConverter]::ConvertFromString('#6C88AA'))
        $HeaderTimer.Text = 'IDLE'
    }
}

function Show-MenuView {
    $ProgressView.Visibility = 'Collapsed'
    $MenuView.Visibility = 'Visible'
    if (!$SelfTest -and $window.Width -gt 900) { $window.Width = 820; $window.Height = 710 }
}
function Show-ProgressView {
    $MenuView.Visibility = 'Collapsed'
    $ProgressView.Visibility = 'Visible'
    if (!$SelfTest -and $window.Width -lt 1040) { $window.Width = 1080; $window.Height = 760 }
    Update-ProgressView $true
    $timer.Start()
}

function Update-ProgressView([bool]$force = $false) {
    $proj = $script:project
    if (!$proj) { return }
    $PvGame.Text = if ($SourcePath.Text -and $SourcePath.Text -notmatch '^Drop one') { $SourcePath.Text } else { '—' }
    $PvGame.ToolTip = $PvGame.Text
    $PvProject.Text = $proj
    $PvProject.ToolTip = $proj
    $ProgressReport.IsEnabled = Test-Path -LiteralPath "$proj\REPORT.md" -PathType Leaf
    $OpenBrowser.IsEnabled = Test-Path -LiteralPath "$proj\cards\PROGRESS.html" -PathType Leaf
    $nowPath = "$proj\cards\.rom2rust\now.js"
    $progPath = "$proj\cards\.rom2rust\progress.js"
    $litSet = @{}
    if ((Test-Path -LiteralPath $nowPath -PathType Leaf) -and ($force -or ((Get-Date) - $script:lastNowPoll).TotalSeconds -ge 2)) {
        $script:lastNowPoll = Get-Date
        try {
            $rawNow = Get-Content -LiteralPath $nowPath -Raw -Encoding UTF8
            $nowObj = $rawNow -replace '^now\(','' -replace '\);?\s*$','' | ConvertFrom-Json
            if ($nowObj.cards -and $nowObj.cards.Count -gt 0) {
                foreach ($cid in $nowObj.cards) { $litSet[$cid] = $true }
                $PvTracker.Text = "Batch ($($nowObj.cards.Count)): $($nowObj.step) · $($nowObj.percent)%"
                $PvBar.Value = [double]$nowObj.percent
            } elseif ($nowObj.step) {
                $PvTracker.Text = "$($nowObj.step)"
                $PvBar.IsIndeterminate = $true
            } else {
                $PvBar.IsIndeterminate = $false
                if ($script:jobProcess) { $PvTracker.Text = $Summary.Text }
            }
        } catch { }
    }
    if ((Test-Path -LiteralPath $progPath -PathType Leaf) -and ($force -or ((Get-Date) - $script:lastCardPoll).TotalSeconds -ge 10)) {
        $script:lastCardPoll = Get-Date
        try {
            $rawProg = Get-Content -LiteralPath $progPath -Raw -Encoding UTF8
            $d = $rawProg -replace '^show\(','' -replace '\);?\s*$','' | ConvertFrom-Json
            if ($d.source) { $PvGame.Text = $d.source; $PvGame.ToolTip = $d.source }
            if ($d.project) { $PvProject.Text = $d.project; $PvProject.ToolTip = $d.project }
            $cards = $d.cards
            $total = $cards.Count
            $done = 0; $blocked = 0; $partial = 0; $tokAll = 0.0; $tokDone = 0.0
            $codeGroups = [ordered]@{}; $dataGroups = [ordered]@{}
            foreach ($c in $cards) {
                $cid = $c[0]; $cfile = $c[1]; $ckind = $c[2]; $cgroup = $c[3]; $ctok = [double]$c[4]
                $stProp = $d.status.PSObject.Properties[$cid]
                $cs = if ($stProp) { $stProp.Value.s } else { 'todo' }
                $cwhy = if ($stProp) { $stProp.Value.why } else { '' }
                $tokAll += $ctok
                if ($cs -eq 'done') { $done++; $tokDone += $ctok }
                elseif ($cs -eq 'blocked') { $blocked++ }
                elseif ($cs -eq 'part') { $partial++ }
                $item = [PSCustomObject]@{ Id = $cid; File = $cfile; State = $cs; Why = $cwhy; Lit = $litSet.ContainsKey($cid) }
                $bucket = if ($ckind -eq 'data') { $dataGroups } else { $codeGroups }
                if (!$bucket.Contains($cgroup)) { $bucket[$cgroup] = New-Object Collections.Generic.List[object] }
                $bucket[$cgroup].Add($item)
            }
            $PvDone.Text = $done.ToString('N0')
            $PvTotal.Text = "/ $($total.ToString('N0')) done"
            $pct = if ($total) { ($done / $total) * 100.0 } else { 0 }
            $PvPct.Text = ('{0:F1}%' -f $pct)
            $PvSize.Text = if ($tokAll -gt 0) { ('{0:F1}% size' -f (($tokDone / $tokAll) * 100.0)) } else { '' }
            $PvBlocked.Text = if ($blocked) { "$blocked blocked" } elseif ($partial) { "$partial partial" } else { '' }
            if (!$PvBar.IsIndeterminate -and ($PvBar.Value -eq 0 -or !$script:jobProcess)) {
                $PvBar.Value = $pct
                if (!$script:jobProcess) { $PvTracker.Text = if ($blocked) { "$blocked blocked · $($total - $done) left" } else { 'Idle' } }
            }
            $PvUpdated.Text = 'Updated ' + ([DateTimeOffset]::Parse($d.at).LocalDateTime.ToString('T'))
            # Gameplay strip
            $g = $d.gameplay
            $PvPlaySummary.Text = if ($g -and $g.summary) { $g.summary } else { 'Waiting for playback.' }
            $PvPlaySteps.Children.Clear()
            $names = @('Boot','Title','Main menu','New game','Gameplay','Save','Ending')
            for ($i = 0; $i -lt 7; $i++) {
                $st = if ($g -and $g.stages -and $g.stages.Count -gt $i) { $g.stages[$i].status } else { 'pending' }
                $col = switch ($st) { 'verified' { '#24835b' } 'failed' { '#c44a31' } 'pending' { '#6c7a89' } 'unconfigured' { '#6c7a89' } default { '#c99223' } }
                $b = New-Object Windows.Controls.Border
                $b.Background = $window.Resources['CardBg2']
                $b.BorderBrush = New-Object Windows.Media.SolidColorBrush ([Windows.Media.ColorConverter]::ConvertFromString($col))
                $b.BorderThickness = [Windows.Thickness]::new(0, 3, 0, 0)
                $b.Margin = [Windows.Thickness]::new(0, 0, 4, 0)
                $b.Padding = [Windows.Thickness]::new(6, 3, 6, 3)
                $sp = New-Object Windows.Controls.DockPanel
                $t1 = New-Object Windows.Controls.TextBlock; $t1.Text = $names[$i]; $t1.FontSize = 11; $t1.FontWeight = 'SemiBold'; $t1.Foreground = $window.Resources['TextPrimary']
                $t2 = New-Object Windows.Controls.TextBlock; $t2.Text = $st; $t2.FontSize = 10; $t2.Foreground = $window.Resources['TextMuted']; [Windows.Controls.DockPanel]::SetDock($t2, 'Right')
                $sp.Children.Add($t2) | Out-Null; $sp.Children.Add($t1) | Out-Null
                $b.Child = $sp
                $PvPlaySteps.Children.Add($b) | Out-Null
            }
            # Render Code & Data card maps natively
            $PvMaps.Children.Clear()
            $rank = @{ done = 0; part = 1; blocked = 2; todo = 3 }
            $brushes = @{
                done = $window.Resources['DoneFg']; part = $window.Resources['WarnFg']
                blocked = $window.Resources['BadFg']; todo = $window.Resources['TodoFg']
            }
            foreach ($secSpec in @(@('Code', $codeGroups), @('Data', $dataGroups))) {
                $secTitle = $secSpec[0]; $groups = $secSpec[1]
                if ($groups.Count -eq 0) { continue }
                $secDone = 0; $secTot = 0
                foreach ($gv in $groups.Values) { $secTot += $gv.Count; $secDone += @($gv | Where-Object { $_.State -eq 'done' }).Count }
                $card = New-Object Windows.Controls.Border
                $card.Background = $window.Resources['CardBg']; $card.BorderBrush = $window.Resources['BorderLine']
                $card.BorderThickness = [Windows.Thickness]::new(1); $card.CornerRadius = [Windows.CornerRadius]::new(7)
                $card.Padding = [Windows.Thickness]::new(10, 7, 10, 8); $card.Margin = [Windows.Thickness]::new(0, 0, 0, 7)
                $outer = New-Object Windows.Controls.StackPanel
                $hdr = New-Object Windows.Controls.StackPanel; $hdr.Orientation = 'Horizontal'; $hdr.Margin = [Windows.Thickness]::new(0, 0, 0, 5)
                $ht = New-Object Windows.Controls.TextBlock; $ht.Text = $secTitle; $ht.FontSize = 12.5; $ht.FontWeight = 'SemiBold'; $ht.Foreground = $window.Resources['TextPrimary']; $ht.Margin = [Windows.Thickness]::new(0, 0, 8, 0)
                $hc = New-Object Windows.Controls.TextBlock; $hc.Text = "$secDone of $secTot done"; $hc.FontSize = 11.5; $hc.Foreground = $window.Resources['TextMuted']; $hc.VerticalAlignment = 'Bottom'
                $hdr.Children.Add($ht) | Out-Null; $hdr.Children.Add($hc) | Out-Null
                $outer.Children.Add($hdr) | Out-Null
                $wrap = New-Object Windows.Controls.WrapPanel
                foreach ($gk in ($groups.Keys | Sort-Object { -($groups[$_].Count) })) {
                    $list = @($groups[$gk] | Sort-Object { $rank[$_.State] })
                    $gd = @($list | Where-Object { $_.State -eq 'done' }).Count
                    $gb = New-Object Windows.Controls.Border
                    $gb.Background = $window.Resources['CardBg2']; $gb.BorderBrush = $window.Resources['BorderLine']
                    $gb.BorderThickness = [Windows.Thickness]::new(1); $gb.CornerRadius = [Windows.CornerRadius]::new(4)
                    $gb.Padding = [Windows.Thickness]::new(6, 4, 6, 5); $gb.Margin = [Windows.Thickness]::new(0, 0, 5, 5)
                    $gsp = New-Object Windows.Controls.StackPanel
                    $glbl = New-Object Windows.Controls.DockPanel; $glbl.Margin = [Windows.Thickness]::new(0, 0, 0, 3)
                    $gn = New-Object Windows.Controls.TextBlock; $gn.Text = $gk; $gn.FontSize = 10.5; $gn.FontWeight = 'SemiBold'; $gn.Foreground = $window.Resources['TextPrimary']; $gn.Margin = [Windows.Thickness]::new(0, 0, 8, 0)
                    $gc = New-Object Windows.Controls.TextBlock; $gc.Text = "$gd/$($list.Count)"; $gc.FontSize = 10; $gc.Foreground = $window.Resources['TextMuted']; [Windows.Controls.DockPanel]::SetDock($gc, 'Right')
                    $glbl.Children.Add($gc) | Out-Null; $glbl.Children.Add($gn) | Out-Null
                    $gsp.Children.Add($glbl) | Out-Null
                    $gwrap = New-Object Windows.Controls.WrapPanel
                    $cols = [Math]::Max(5, [Math]::Min(42, [int][Math]::Ceiling([Math]::Sqrt($list.Count * 2.4))))
                    $gwrap.MaxWidth = $cols * 9
                    foreach ($it in $list) {
                        $sq = New-Object Windows.Controls.Border
                        $sq.Width = 7; $sq.Height = 7; $sq.Margin = [Windows.Thickness]::new(1)
                        $sq.CornerRadius = [Windows.CornerRadius]::new(1.5)
                        $sq.Background = $brushes[$it.State]
                        if ($it.Lit) { $sq.BorderBrush = $window.Resources['StateFg']; $sq.BorderThickness = [Windows.Thickness]::new(1.2) }
                        $sq.ToolTip = "$($it.File)`n$($it.Id) — $($it.State)$(if ($it.Why) { "`n$($it.Why)" })"
                        $gwrap.Children.Add($sq) | Out-Null
                    }
                    $gsp.Children.Add($gwrap) | Out-Null
                    $gb.Child = $gsp
                    $wrap.Children.Add($gb) | Out-Null
                }
                $outer.Children.Add($wrap) | Out-Null
                $card.Child = $outer
                $PvMaps.Children.Add($card) | Out-Null
            }
        } catch { }
    }
}

function Show-LauncherError($message) {
    $JobState.Text = 'ATTENTION'
    $Summary.Text = 'Check the project'
    $Detail.Text = $message
    $Detail.ToolTip = $message
}
function Show-ProtectionBlock {
    Show-LauncherError 'Check Protection history in Windows Security before retrying. Keep the existing project and leave protection enabled.'
    $Summary.Text = 'Security software blocked a file'
}
function Set-LauncherProject([string]$path) {
    $script:project = $path
    $OutputPath.Text = $path
    $OutputPath.ToolTip = $path
    $ProgressPage.IsEnabled = $path -and (Test-Path -LiteralPath "$path\cards\PROGRESS.html" -PathType Leaf)
    $Report.IsEnabled = $path -and (Test-Path -LiteralPath "$path\REPORT.md" -PathType Leaf)
    $StartJob.Content = if ($ProgressPage.IsEnabled) { 'Resume conversion' } else { 'Start conversion' }
}
function Set-LauncherSource([string]$path) {
    if ($script:jobProcess) { return }
    if ($path -notmatch '\.(gba|agb|zip)$' -or !(Test-Path -LiteralPath $path -PathType Leaf)) {
        Show-LauncherError 'Choose a Game Boy Advance ROM or a ZIP containing one.'
        return
    }
    $SourcePath.Text = $path
    $SourcePath.ToolTip = $path
    $name = ([IO.Path]::GetFileNameWithoutExtension($path) -replace '\([^)]*\)|\[[^\]]*\]', '' -replace '[^A-Za-z0-9]+','-').Trim('-')
    if (!$name) { $name = 'Game' }
    $parent = Split-Path -LiteralPath $path
    if ((Split-Path $parent -Leaf) -eq 'rom' -and (Test-Path -LiteralPath "$parent\..\cards")) {
        Set-LauncherProject (Split-Path -LiteralPath $parent)
    } else {
        Set-LauncherProject (Join-Path $homeFolder "$name-Rust")
    }
    $StartJob.IsEnabled = $true
    $RunLog.IsEnabled = $false
    $JobState.Text = 'READY'
    $Summary.Text = [IO.Path]::GetFileName($path)
    $Detail.Text = 'The pipeline checks for an existing project before it starts.'
    $Detail.ToolTip = $null
}
function Open-LauncherFile([string]$file) {
    if ($SelfTest) { return }
    try { Invoke-Item -LiteralPath $file } catch { [Windows.MessageBox]::Show($_.Exception.Message, 'Rom-2-Rust') | Out-Null }
}
function Set-LauncherBusy([bool]$busy) {
    $window.FindName('BuildApk').IsEnabled = !$busy
    $ModelMode.IsEnabled = $ModelId.IsEnabled = !$busy
    $PickFile.IsEnabled = $PickFolder.IsEnabled = $OpenProject.IsEnabled = $StartJob.IsEnabled = !$busy
    $DropZone.AllowDrop = !$busy
    $Activity.IsIndeterminate = $busy
    $StartJob.Content = if ($busy) { 'Conversion running' } elseif ($ProgressPage.IsEnabled) { 'Resume conversion' } else { 'Start conversion' }
}
function Start-LauncherRun {
    if ($script:jobProcess) { return }
    try {
        if (!(Test-Path -LiteralPath $exe -PathType Leaf)) { throw 'Rom2Rust is missing. Check Windows Security protection history if previously installed. For a new installation, run cargo build --release --manifest-path rust/Cargo.toml.' }
        if (!(Test-Path -LiteralPath $SourcePath.Text -PathType Leaf)) { throw 'Select a ROM that exists on this computer.' }
        $dest = $script:project
        if (!$dest -or $dest -match '["\r\n]' -or $dest -eq [IO.Path]::GetPathRoot($dest)) { throw 'Choose a project folder below the drive root.' }
        if ((Test-Path -LiteralPath $dest) -and !(Test-Path -LiteralPath "$dest\rom") -and (Get-ChildItem -LiteralPath $dest -Force | Select-Object -First 1)) {
            throw 'Select an empty folder or the root of a Rom-2-Rust project.'
        }
        $dir = Join-Path $env:LOCALAPPDATA 'Rom2Rust\Logs'
        [IO.Directory]::CreateDirectory($dir) | Out-Null
        $script:log = Join-Path $dir ("convert-" + (Get-Date -Format 'yyyyMMdd-HHmmss-fff') + '.log')
        $script:opened = $false
        $script:recentReport = $false
        $script:began = Get-Date
        $arguments = 'convert "{0}" "{1}"' -f $SourcePath.Text, $dest.TrimEnd('\')
        if ($ModelMode.SelectedIndex -in 1, 2 -and $ModelId.Text.Trim()) {
            $arguments += ' --models "{0}"' -f $ModelId.Text.Trim()
        }
        if (!$window.FindName('BuildApk').IsChecked) { $arguments += ' --no-apk' }
        $script:jobProcess = Start-Process -FilePath $exe -WorkingDirectory $root -ArgumentList $arguments -WindowStyle Hidden -PassThru -RedirectStandardOutput $script:log -RedirectStandardError "$script:log.err"
        Set-LauncherBusy $true
        $JobState.Text = 'RUNNING'
        $Summary.Text = 'Checking the ROM'
        $Detail.Text = 'Keep this window open. The pipeline will run unattended.'
        $Report.IsEnabled = $false
        $RunLog.IsEnabled = $true
        if (!$SelfTest -and $AutoOpen.IsChecked) {
            $script:opened = $true
            Show-ProgressView
        }
        $timer.Start()
    } catch {
        $cause = $_.Exception
        while ($cause) {
            if ($cause -is [ComponentModel.Win32Exception] -and $cause.NativeErrorCode -in 225,226) {
                Show-ProtectionBlock
                return
            }
            $cause = $cause.InnerException
        }
        Show-LauncherError $_.Exception.Message
    }
}
function Update-LauncherRun {
    if (!$script:jobProcess) { return }
    $done = $script:jobProcess.HasExited
    if ($done) { $script:jobProcess.WaitForExit() }
    $tail = @(Get-Content -LiteralPath $script:log -Encoding UTF8 -Tail 15 -ErrorAction SilentlyContinue)
    $end = @(Get-Content -LiteralPath "$script:log.err" -Encoding UTF8 -Tail 8 -ErrorAction SilentlyContinue)
    $projectDir = $script:project
    $page = "$projectDir\cards\PROGRESS.html"
    $ProgressPage.IsEnabled = Test-Path -LiteralPath $page -PathType Leaf
    if ($ProgressPage.IsEnabled -and !$script:opened -and $AutoOpen.IsChecked -and ($done -eq $false) -and !$SelfTest) {
        $script:opened = $true
        Show-ProgressView
    }
    if (!$done) {
        $step = $null
        try {
            $js = Get-Content -LiteralPath "$projectDir\cards\.rom2rust\now.js" -Raw -Encoding UTF8
            $step = ($js -replace '^now\(','' -replace '\);?\s*$','' | ConvertFrom-Json).step
        } catch { }
        if ($step) { $Summary.Text = $step }
        elseif ($tail -match '^== ') { $Summary.Text = (($tail -match '^== ')[-1] -replace '^== ','') }
        $Detail.Text = 'Elapsed ' + ((Get-Date) - $script:began).ToString('hh\:mm\:ss') + '   /   ' + (Split-Path -Leaf $projectDir)
        return
    }
    $exitCode = $script:jobProcess.ExitCode
    $script:jobProcess.Dispose()
    $script:jobProcess = $null
    Set-LauncherBusy $false
    $reportFile = Get-Item -LiteralPath "$projectDir\REPORT.md" -ErrorAction SilentlyContinue
    $script:recentReport = $reportFile -and $reportFile.LastWriteTime -ge $script:began
    $Report.IsEnabled = $script:recentReport
    if ($exitCode -ne 0 -and (@($tail + $end) -match '\bos error (225|226)\b')) {
        Show-ProtectionBlock
        return
    }
    if ($script:recentReport) {
        $summaryLines = Get-Content -LiteralPath $reportFile.FullName -Encoding UTF8 -TotalCount 10
        $JobState.Text = if ($exitCode -eq 0) { 'FINISHED' } else { 'ATTENTION' }
        $Summary.Text = $summaryLines[2]
        $Detail.Text = 'Open the report for playback differences, card counts and the APK build result.'
    } else {
        $messages = @($tail + $end | Where-Object { $_ -match '\S' })
        $duplicate = $messages | Select-String 'This ROM has a project already: (.+)$' | Select-Object -First 1
        if ($duplicate) {
            Set-LauncherProject $duplicate.Matches[0].Groups[1].Value.Trim()
            $JobState.Text = 'FOUND'
            $Summary.Text = 'Existing project found'
            $Detail.Text = 'Check the updated folder above, then resume to keep completed cards.'
        } else {
            Show-LauncherError ($messages | Select-Object -Last 1)
        }
    }
    if ($ProgressView.Visibility -eq 'Visible') { Update-ProgressView $true }
    else { $timer.Stop() }
}
# 1-second timer so the top-right clock always ticks live every second.
$timer = New-Object Windows.Threading.DispatcherTimer
$timer.Interval = [TimeSpan]::FromSeconds(1)
$timer.Add_Tick({
    Update-LiveTimer
    if ($script:jobProcess -and ((Get-Date) - $script:lastRunPoll).TotalSeconds -ge 2) {
        $script:lastRunPoll = Get-Date
        Update-LauncherRun
    }
    if ($ProgressView.Visibility -eq 'Visible') { Update-ProgressView $false }
})
$PickFile.Add_Click({
    $dialog = New-Object Microsoft.Win32.OpenFileDialog
    $dialog.Filter = 'GBA game or archive|*.gba;*.agb;*.zip'
    if ($dialog.ShowDialog($window)) { Set-LauncherSource $dialog.FileName }
})
$PickFolder.Add_Click({
    $dialog = New-Object Windows.Forms.FolderBrowserDialog
    $dialog.Description = 'Select the project folder itself, or create a new one here.'
    $dialog.SelectedPath = Split-Path -LiteralPath $script:project
    if ($dialog.ShowDialog() -eq 'OK') { Set-LauncherProject $dialog.SelectedPath }
    $dialog.Dispose()
})
$OpenProject.Add_Click({
    $dialog = New-Object Windows.Forms.FolderBrowserDialog
    $dialog.Description = 'Select a project containing a rom folder.'
    $dialog.SelectedPath = $homeFolder
    if ($dialog.ShowDialog() -eq 'OK') {
        $path = $dialog.SelectedPath
        $roms = @(Get-ChildItem -LiteralPath "$path\rom" -Filter '*.gba' -File -ErrorAction SilentlyContinue)
        if ($roms.Count -eq 1) {
            Set-LauncherSource $roms[0].FullName
            Set-LauncherProject $path
        } else { Show-LauncherError 'Select the project folder containing one .gba file in its rom folder.' }
    }
    $dialog.Dispose()
})
$DropZone.Add_DragOver({ param($sender,$eventArgs)
    $eventArgs.Effects = if ($eventArgs.Data.GetDataPresent('FileDrop')) { 'Copy' } else { 'None' }
    $eventArgs.Handled = $true
})
$DropZone.Add_Drop({ param($sender,$eventArgs)
    $paths = $eventArgs.Data.GetData('FileDrop')
    if ($paths.Count -eq 1) { Set-LauncherSource $paths[0] } else { Show-LauncherError 'Drop one ROM at a time.' }
})
$SourcePath.Add_TextChanged({ $PickFolder.IsEnabled = $true })
$StartJob.Add_Click({ Start-LauncherRun })
$window.FindName('PipelineMap').Add_Click({ Open-LauncherFile "$root\PIPELINE.html" })
$ProgressPage.Add_Click({ Show-ProgressView })
$BackToMenu.Add_Click({ Show-MenuView })
$OpenBrowser.Add_Click({ Open-LauncherFile "$script:project\cards\PROGRESS.html" })
$ProgressReport.Add_Click({ Open-LauncherFile "$script:project\REPORT.md" })
$Report.Add_Click({ Open-LauncherFile "$script:project\REPORT.md" })
$RunLog.Add_Click({
    $combined = "$script:log.txt"
    Get-Content -LiteralPath $script:log,"$script:log.err" -Encoding UTF8 | Set-Content -LiteralPath $combined -Encoding UTF8
    Open-LauncherFile $combined
})
$window.Add_Closing({ param($sender,$eventArgs)
    if ($script:jobProcess) {
        $eventArgs.Cancel = $true
        $window.WindowState = 'Minimized'
    }
})
Update-LiveTimer
if ($SelfTest) {
    . "$root\launcher-test.ps1"
} else {
    $window.ShowDialog() | Out-Null
}
