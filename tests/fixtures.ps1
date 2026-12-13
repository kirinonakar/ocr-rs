# Synthetic local fixtures for the native Windows end-to-end checks.
param([Parameter(Mandatory)][string]$Directory)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing
$null = New-Item -ItemType Directory -Force -Path $Directory
$root = (Resolve-Path -LiteralPath $Directory).Path
$sheet = [Drawing.Bitmap]::new(1340, 1690)
$g = [Drawing.Graphics]::FromImage($sheet)
$g.Clear([Drawing.Color]::White)
$g.TextRenderingHint = 'AntiAliasGridFit'
$ink = [Drawing.SolidBrush]::new([Drawing.Color]::FromArgb(15, 27, 44))
$blue = [Drawing.SolidBrush]::new([Drawing.Color]::FromArgb(40, 105, 211))
$rule = [Drawing.Pen]::new($ink, 2)
function Write-FixtureLine([string]$Text,[single]$X,[single]$Y,[int]$Size=24,[string]$Family='Malgun Gothic',[bool]$Bold=$false) {
    $style = if ($Bold) { [Drawing.FontStyle]::Bold } else { [Drawing.FontStyle]::Regular }
    $font = [Drawing.Font]::new($Family,$Size,$style)
    try { $g.DrawString($Text,$font,$ink,$X,$Y) } finally { $font.Dispose() }
}
function Save-FixtureArea([string]$Name,[int]$Left,[int]$Top,[int]$Width,[int]$Height) {
    $part = $sheet.Clone([Drawing.Rectangle]::new($Left,$Top,$Width,$Height),[Drawing.Imaging.PixelFormat]::Format24bppRgb)
    try { $part.Save((Join-Path $root "$Name.png"), [Drawing.Imaging.ImageFormat]::Png) } finally { $part.Dispose() }
}
try {
    Write-FixtureLine '분기별 매출 보고서' 74 56 42 'Malgun Gothic' $true
    Write-FixtureLine '서울과 부산의 2026년 매출을 비교합니다.' 76 172 28
    Write-FixtureLine '日本語の文字を認識します。東京と大阪' 76 232 28 'Yu Gothic'
    Write-FixtureLine 'Revenue growth in 2026' 76 296 28 'Segoe UI'
    Save-FixtureArea '한글 日本語' 48 155 1100 215
    Write-FixtureLine '1. 매출 현황' 76 400 30 'Malgun Gothic' $true
    foreach ($i in 0..3) {
        $g.DrawLine($rule,90+$i*380,497,90+$i*380,785)
        $g.DrawLine($rule,90,497+$i*96,1230,497+$i*96)
    }
    $cells = @('City','2025','2026','Seoul','120','160','Busan','80','110')
    foreach ($i in 0..8) {
        Write-FixtureLine $cells[$i] (129+380*($i%3)) (513+96*[math]::Floor($i/3)) 28 'Segoe UI' ($i -lt 3)
    }
    Save-FixtureArea 'table' 60 472 1200 340
    Write-FixtureLine '2. 수식' 76 848 30 'Malgun Gothic' $true
    Write-FixtureLine 'E = mc²' 520 915 54 'Cambria Math'
    Save-FixtureArea 'formula' 465 912 408 132
    Write-FixtureLine '3. 그래프' 76 1090 30 'Malgun Gothic' $true
    Save-FixtureArea 'heading-space' 73 394 248 70
    Save-FixtureArea 'heading-digit' 73 1084 190 68
    Write-FixtureLine 'Sales by quarter' 491 1160 28 'Segoe UI' $true
    $g.DrawLine($rule,220,1240,220,1530)
    $g.DrawLine($rule,220,1530,1140,1530)
    $values = @(40,90,60,110)
    foreach ($i in 0..3) {
        $x = 282 + $i * 224
        $y = 1530 - $values[$i] * 2
        $g.FillRectangle($blue,$x,$y,105,1530-$y)
        Write-FixtureLine "$($values[$i])" ($x+22) ($y-52) 23 'Segoe UI'
        Write-FixtureLine "Q$($i+1)" ($x+22) 1542 23 'Segoe UI'
    }
    Save-FixtureArea 'chart' 162 1154 1010 475
    Save-FixtureArea 'report' 0 0 $sheet.Width $sheet.Height
} finally {
    $rule.Dispose()
    $ink.Dispose()
    $blue.Dispose()
    $g.Dispose()
    $sheet.Dispose()
}
