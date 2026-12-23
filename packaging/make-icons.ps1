# Generates ASPM's icons with System.Drawing: the exe .ico (aspm.ico), the window icon
# (packaging\icon-256.png) and the MSIX assets (packaging\Assets).
# Design: rounded square, solid purple, white "{ }" with a play triangle inside.
param([string]$Out = (Join-Path $PSScriptRoot "Assets"))

Add-Type -AssemblyName System.Drawing
$ErrorActionPreference = "Stop"
New-Item -ItemType Directory -Force $Out | Out-Null

$Fill = [System.Drawing.Color]::FromArgb(255, 0x6B, 0x4F, 0xD3)

function RoundRect([float]$x, [float]$y, [float]$w, [float]$h, [float]$r) {
    $p = New-Object System.Drawing.Drawing2D.GraphicsPath
    $r = [Math]::Min($r, [Math]::Min($w, $h) / 2)
    if ($r -le 0.5) { $p.AddRectangle((New-Object System.Drawing.RectangleF $x, $y, $w, $h)); return $p }
    $d = 2 * $r
    $p.AddArc($x, $y, $d, $d, 180, 90)
    $p.AddArc($x + $w - $d, $y, $d, $d, 270, 90)
    $p.AddArc($x + $w - $d, $y + $h - $d, $d, $d, 0, 90)
    $p.AddArc($x, $y + $h - $d, $d, $d, 90, 90)
    $p.CloseFigure()
    return $p
}

# "{ ▶ }" inside a square of size $s at ($ox,$oy)
function DrawGlyph($g, [float]$ox, [float]$oy, [float]$s) {
    $white = New-Object System.Drawing.SolidBrush ([System.Drawing.Color]::White)
    $fmt = New-Object System.Drawing.StringFormat
    $fmt.Alignment = [System.Drawing.StringAlignment]::Center
    $fmt.LineAlignment = [System.Drawing.StringAlignment]::Center
    $family = New-Object System.Drawing.FontFamily "Segoe UI"
    $em = $s * 0.62
    foreach ($side in @(@{ t = "{"; x = 0.24 }, @{ t = "}"; x = 0.76 })) {
        $path = New-Object System.Drawing.Drawing2D.GraphicsPath
        $rect = New-Object System.Drawing.RectangleF ($ox + $s * $side.x - $s * 0.25), ($oy - $s * 0.04), ($s * 0.5), $s
        $path.AddString($side.t, $family, [int][System.Drawing.FontStyle]::Bold, $em, $rect, $fmt)
        $g.FillPath($white, $path)
    }
    $cx = $ox + $s * 0.52; $cy = $oy + $s * 0.5; $h = $s * 0.30
    $tri = [System.Drawing.PointF[]]@(
        (New-Object System.Drawing.PointF ($cx - $h * 0.45), ($cy - $h / 2)),
        (New-Object System.Drawing.PointF ($cx + $h * 0.55), $cy),
        (New-Object System.Drawing.PointF ($cx - $h * 0.45), ($cy + $h / 2))
    )
    $g.FillPolygon($white, $tri)
}

function NewCanvas([int]$w, [int]$h) {
    $bmp = New-Object System.Drawing.Bitmap $w, $h, ([System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::AntiAlias
    $g.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::HighQuality
    $g.CompositingQuality = [System.Drawing.Drawing2D.CompositingQuality]::HighQuality
    $g.TextRenderingHint = [System.Drawing.Text.TextRenderingHint]::AntiAlias
    $g.Clear([System.Drawing.Color]::Transparent)
    return @($bmp, $g)
}

function FillBg($g, [float]$x, [float]$y, [float]$w, [float]$h, [float]$radius) {
    $brush = New-Object System.Drawing.SolidBrush $Fill
    $g.FillPath($brush, (RoundRect $x $y $w $h $radius))
}

function SquareBitmap([int]$size, [float]$margin = 0.0) {
    $bmp, $g = NewCanvas $size $size
    $m = $size * $margin
    $inner = $size - 2 * $m
    FillBg $g $m $m $inner $inner ($inner * 0.22)
    DrawGlyph $g $m $m $inner
    $g.Dispose()
    return $bmp
}

function SquareIcon([int]$size, [string]$file, [float]$margin = 0.0) {
    $bmp = SquareBitmap $size $margin
    $bmp.Save($file, [System.Drawing.Imaging.ImageFormat]::Png)
    $bmp.Dispose()
}

function WideIcon([int]$w, [int]$h, [string]$file) {
    $bmp, $g = NewCanvas $w $h
    FillBg $g 0 0 $w $h 0
    $s = $h * 0.8
    DrawGlyph $g (($w - $s) / 2) (($h - $s) / 2) $s
    $bmp.Save($file, [System.Drawing.Imaging.ImageFormat]::Png)
    $g.Dispose(); $bmp.Dispose()
}

$scales = @{ 100 = 1.0; 125 = 1.25; 150 = 1.5; 200 = 2.0; 400 = 4.0 }
foreach ($sc in $scales.Keys) {
    $k = $scales[$sc]
    SquareIcon ([int][Math]::Round(44 * $k)) (Join-Path $Out "Square44x44Logo.scale-$sc.png") 0.0
    SquareIcon ([int][Math]::Round(150 * $k)) (Join-Path $Out "Square150x150Logo.scale-$sc.png") 0.12
    SquareIcon ([int][Math]::Round(71 * $k)) (Join-Path $Out "SmallTile.scale-$sc.png") 0.12
    SquareIcon ([int][Math]::Round(310 * $k)) (Join-Path $Out "LargeTile.scale-$sc.png") 0.15
    SquareIcon ([int][Math]::Round(50 * $k)) (Join-Path $Out "StoreLogo.scale-$sc.png") 0.0
    WideIcon ([int][Math]::Round(310 * $k)) ([int][Math]::Round(150 * $k)) (Join-Path $Out "Wide310x150Logo.scale-$sc.png")
}
foreach ($t in 16, 20, 24, 30, 32, 36, 40, 48, 60, 64, 72, 80, 96, 256) {
    $file = Join-Path $Out "Square44x44Logo.targetsize-$t.png"
    SquareIcon $t $file 0.0
    Copy-Item $file (Join-Path $Out "Square44x44Logo.targetsize-${t}_altform-unplated.png")
    Copy-Item $file (Join-Path $Out "Square44x44Logo.targetsize-${t}_altform-lightunplated.png")
}

# Window icon embedded by src\main.rs
SquareIcon 256 (Join-Path $PSScriptRoot "icon-256.png") 0.0

# Icons of the Chrome extension, when its repo is next to this one
$Ext = Join-Path $PSScriptRoot "..\..\chrome-extension-module-aspm\icons"
if (Test-Path $Ext) { foreach ($s in 16, 48, 128) { SquareIcon $s (Join-Path $Ext "$s.png") 0.0 } }

# Multi-size .ico (PNG-compressed entries) for the exe
$icoSizes = 16, 20, 24, 32, 40, 48, 64, 256
$pngs = foreach ($s in $icoSizes) {
    $bmp = SquareBitmap $s 0.0
    $ms = New-Object System.IO.MemoryStream
    $bmp.Save($ms, [System.Drawing.Imaging.ImageFormat]::Png)
    $bmp.Dispose()
    , $ms.ToArray()
}
$ico = New-Object System.IO.MemoryStream
$bw = New-Object System.IO.BinaryWriter $ico
$bw.Write([UInt16]0); $bw.Write([UInt16]1); $bw.Write([UInt16]$icoSizes.Count)
$offset = 6 + 16 * $icoSizes.Count
for ($i = 0; $i -lt $icoSizes.Count; $i++) {
    $s = $icoSizes[$i]; $len = $pngs[$i].Length
    $bw.Write([byte]($(if ($s -ge 256) { 0 } else { $s })))
    $bw.Write([byte]($(if ($s -ge 256) { 0 } else { $s })))
    $bw.Write([byte]0); $bw.Write([byte]0)
    $bw.Write([UInt16]1); $bw.Write([UInt16]32)
    $bw.Write([UInt32]$len); $bw.Write([UInt32]$offset)
    $offset += $len
}
foreach ($p in $pngs) { $bw.Write($p) }
$bw.Flush()
[System.IO.File]::WriteAllBytes((Join-Path $PSScriptRoot "..\aspm.ico"), $ico.ToArray())
"icons written to $Out, packaging\icon-256.png and aspm.ico"
