# Draw Tidepool's icon and write the files built from it:
#
#   assets\tidepool.ico   every size Windows asks for (16-256 px)
#   assets\tidepool.res   the same images as an icon resource (ID 1), linked
#                         into the programs by their build scripts
#   assets\tidepool.png   256 px, for documents
#
#   tools\make-icon.ps1 [-Preview <file.png>]
#
# The mark is the window's logo (theme.slint, Icons.logo): the default accent
# on a rounded tile, with the two waves in the text-on-accent colour. Small
# sizes get relatively thicker strokes and a larger mark so they stay legible.
param([string]$Preview)
$ErrorActionPreference = "Stop"
Add-Type -AssemblyName System.Drawing
$root = Split-Path $PSScriptRoot -Parent
$assets = Join-Path $root "assets"
New-Item -ItemType Directory -Force $assets | Out-Null

$top = [System.Drawing.Color]::FromArgb(255, 0x4c, 0xe6, 0xc0)
$bottom = [System.Drawing.Color]::FromArgb(255, 0x24, 0x9c, 0x80)
$ink = [System.Drawing.Color]::FromArgb(255, 0x04, 0x20, 0x1a)

function Get-Tile([float]$x, [float]$y, [float]$w, [float]$r) {
    $p = New-Object System.Drawing.Drawing2D.GraphicsPath
    $d = 2 * $r
    $p.AddArc($x, $y, $d, $d, 180, 90)
    $p.AddArc($x + $w - $d, $y, $d, $d, 270, 90)
    $p.AddArc($x + $w - $d, $y + $w - $d, $d, $d, 0, 90)
    $p.AddArc($x, $y + $w - $d, $d, $d, 90, 90)
    $p.CloseFigure()
    $p
}

function New-IconImage([int]$s) {
    $bmp = New-Object System.Drawing.Bitmap $s, $s, ([System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::AntiAlias
    $g.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::HighQuality
    $g.CompositingQuality = [System.Drawing.Drawing2D.CompositingQuality]::HighQuality
    $g.Clear([System.Drawing.Color]::Transparent)

    # The tile: edge to edge at the smallest sizes, a little margin above.
    $m = if ($s -le 20) { 0 } elseif ($s -le 48) { 1 } else { [math]::Round($s * 0.04) }
    $w = $s - 2 * $m
    $tile = Get-Tile $m $m $w ($w * 0.24)
    $rect = New-Object System.Drawing.RectangleF $m, $m, $w, $w
    $fill = New-Object System.Drawing.Drawing2D.LinearGradientBrush $rect, $top, $bottom, ([System.Drawing.Drawing2D.LinearGradientMode]::ForwardDiagonal)
    $g.FillPath($fill, $tile)
    if ($s -ge 48) {
        # A soft light from above, and an edge that holds on light backgrounds.
        $hl = New-Object System.Drawing.RectangleF $m, $m, $w, ($w * 0.55)
        $hb = New-Object System.Drawing.RectangleF $m, ($m - 1), $w, ($w * 0.55 + 2)
        $shine = New-Object System.Drawing.Drawing2D.LinearGradientBrush $hb, ([System.Drawing.Color]::FromArgb(60, 255, 255, 255)), ([System.Drawing.Color]::FromArgb(0, 255, 255, 255)), ([System.Drawing.Drawing2D.LinearGradientMode]::Vertical)
        $g.SetClip($tile)
        $g.FillRectangle($shine, $hl)
        $g.ResetClip()
        $edge = New-Object System.Drawing.Pen ([System.Drawing.Color]::FromArgb(70, 0x0b, 0x4a, 0x3c)), ([math]::Max(1.0, $s / 128.0))
        $g.DrawPath($edge, $tile)
    }

    # The waves, from the logo's 24-unit grid (x 2..22, y about 9.5..19),
    # centred on the tile.
    $span = if ($s -le 16) { 0.80 } elseif ($s -le 24) { 0.74 } elseif ($s -le 48) { 0.68 } else { 0.62 }
    $k = $w * $span / 20.0
    $stroke = if ($s -le 16) { 1.6 } elseif ($s -le 20) { 1.8 } elseif ($s -le 24) { 2.0 } elseif ($s -le 32) { 2.5 } elseif ($s -le 48) { 3.4 } else { $s * 0.058 }
    # The lower wave moves down a little at small sizes, so the two stay apart.
    $drop = if ($s -le 24) { 1.6 } elseif ($s -le 32) { 0.8 } else { 0 }
    $ox = $s / 2.0 - 12.0 * $k
    $oy = $s / 2.0 - (14.3 + $drop / 2) * $k
    $P = { param($x, $y) New-Object System.Drawing.PointF ($ox + $x * $k), ($oy + $y * $k) }
    $pen = New-Object System.Drawing.Pen $ink, $stroke
    $pen.StartCap = [System.Drawing.Drawing2D.LineCap]::Round
    $pen.EndCap = [System.Drawing.Drawing2D.LineCap]::Round
    $pen.LineJoin = [System.Drawing.Drawing2D.LineJoin]::Round
    $wave = New-Object System.Drawing.Drawing2D.GraphicsPath
    $wave.AddBezier((& $P 2 14), (& $P 5 8), (& $P 8 8), (& $P 11 14))
    $wave.AddBezier((& $P 11 14), (& $P 14 20), (& $P 17 20), (& $P 22 12))
    $g.DrawPath($pen, $wave)
    $low = New-Object System.Drawing.Drawing2D.GraphicsPath
    $low.AddBezier((& $P 2 (19 + $drop)), (& $P 5 (14 + $drop)), (& $P 8 (14 + $drop)), (& $P 11 (19 + $drop)))
    $g.DrawPath($pen, $low)
    $g.Dispose()
    $bmp
}

# One icon image as a 32-bit DIB with its AND mask (what Windows expects for
# the small sizes), or as PNG for 256 px.
function Get-ImageBytes([System.Drawing.Bitmap]$bmp) {
    $s = $bmp.Width
    $ms = New-Object System.IO.MemoryStream
    if ($s -ge 256) {
        $bmp.Save($ms, [System.Drawing.Imaging.ImageFormat]::Png)
        return , $ms.ToArray()
    }
    $bw = New-Object System.IO.BinaryWriter $ms
    $bw.Write([int]40); $bw.Write([int]$s); $bw.Write([int](2 * $s)); $bw.Write([int16]1); $bw.Write([int16]32)
    $bw.Write([int]0); $bw.Write([int]0); $bw.Write([int]0); $bw.Write([int]0); $bw.Write([int]0); $bw.Write([int]0)
    $data = $bmp.LockBits((New-Object System.Drawing.Rectangle 0, 0, $s, $s), [System.Drawing.Imaging.ImageLockMode]::ReadOnly, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
    $row = New-Object byte[] ($s * 4)
    $alpha = New-Object 'byte[][]' $s
    for ($y = $s - 1; $y -ge 0; $y--) {
        [System.Runtime.InteropServices.Marshal]::Copy([IntPtr]($data.Scan0.ToInt64() + $y * $data.Stride), $row, 0, $s * 4)
        $bw.Write($row)
        $alpha[$y] = [byte[]]($row.Clone())
    }
    $bmp.UnlockBits($data)
    $maskRow = [int]([math]::Ceiling($s / 32.0) * 4)
    for ($y = $s - 1; $y -ge 0; $y--) {
        $bits = New-Object byte[] $maskRow
        for ($x = 0; $x -lt $s; $x++) {
            if ($alpha[$y][$x * 4 + 3] -eq 0) { $bits[$x -shr 3] = $bits[$x -shr 3] -bor (0x80 -shr ($x -band 7)) }
        }
        $bw.Write($bits)
    }
    $bw.Flush()
    , $ms.ToArray()
}

$sizes = 16, 20, 24, 32, 40, 48, 64, 256
$images = @()
foreach ($s in $sizes) {
    $bmp = New-IconImage $s
    $images += [pscustomobject]@{ Size = $s; Bytes = (Get-ImageBytes $bmp); Bitmap = $bmp }
}

# The .ico file.
$ico = New-Object System.IO.MemoryStream
$w = New-Object System.IO.BinaryWriter $ico
$w.Write([int16]0); $w.Write([int16]1); $w.Write([int16]$images.Count)
$offset = 6 + 16 * $images.Count
foreach ($i in $images) {
    $d = if ($i.Size -ge 256) { 0 } else { $i.Size }
    $w.Write([byte]$d); $w.Write([byte]$d); $w.Write([byte]0); $w.Write([byte]0)
    $w.Write([int16]1); $w.Write([int16]32); $w.Write([int]$i.Bytes.Length); $w.Write([int]$offset)
    $offset += $i.Bytes.Length
}
foreach ($i in $images) { $w.Write($i.Bytes) }
$w.Flush()
[System.IO.File]::WriteAllBytes((Join-Path $assets "tidepool.ico"), $ico.ToArray())

# The .res file: an empty first entry, one RT_ICON (3) per image, then the
# RT_GROUP_ICON (14) with ID 1 that lists them. Language neutral.
$res = New-Object System.IO.MemoryStream
$r = New-Object System.IO.BinaryWriter $res
function Write-Entry([int]$type, [int]$id, [int16]$flags, [byte[]]$data) {
    $r.Write([int]$data.Length); $r.Write([int]32)
    $r.Write([uint16]0xFFFF); $r.Write([uint16]$type); $r.Write([uint16]0xFFFF); $r.Write([uint16]$id)
    $r.Write([int]0); $r.Write([int16]$flags); $r.Write([int16]0); $r.Write([int]0); $r.Write([int]0)
    $r.Write($data)
    while ($r.BaseStream.Position % 4 -ne 0) { $r.Write([byte]0) }
}
$r.Write([int]0); $r.Write([int]32); $r.Write([uint16]0xFFFF); $r.Write([uint16]0); $r.Write([uint16]0xFFFF); $r.Write([uint16]0)
$r.Write((New-Object byte[] 16))
$n = 1
foreach ($i in $images) { Write-Entry 3 $n 0x1010 $i.Bytes; $n++ }
$grp = New-Object System.IO.MemoryStream
$gw = New-Object System.IO.BinaryWriter $grp
$gw.Write([int16]0); $gw.Write([int16]1); $gw.Write([int16]$images.Count)
$n = 1
foreach ($i in $images) {
    $d = if ($i.Size -ge 256) { 0 } else { $i.Size }
    $gw.Write([byte]$d); $gw.Write([byte]$d); $gw.Write([byte]0); $gw.Write([byte]0)
    $gw.Write([int16]1); $gw.Write([int16]32); $gw.Write([int]$i.Bytes.Length); $gw.Write([int16]$n)
    $n++
}
$gw.Flush()
Write-Entry 14 1 0x1030 $grp.ToArray()
$r.Flush()
[System.IO.File]::WriteAllBytes((Join-Path $assets "tidepool.res"), $res.ToArray())

$images[-1].Bitmap.Save((Join-Path $assets "tidepool.png"), [System.Drawing.Imaging.ImageFormat]::Png)

if ($Preview) {
    # Every size at 1:1 and enlarged, on a dark and a light background.
    $pw = 1100; $ph = 640
    $sheet = New-Object System.Drawing.Bitmap $pw, $ph
    $g = [System.Drawing.Graphics]::FromImage($sheet)
    $g.FillRectangle((New-Object System.Drawing.SolidBrush ([System.Drawing.Color]::FromArgb(255, 32, 32, 32))), 0, 0, $pw, $ph / 2)
    $g.FillRectangle((New-Object System.Drawing.SolidBrush ([System.Drawing.Color]::FromArgb(255, 243, 243, 243))), 0, $ph / 2, $pw, $ph / 2)
    $g.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::NearestNeighbor
    $g.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::Half
    foreach ($band in 0, 1) {
        $x = 10; $y0 = 10 + $band * $ph / 2
        foreach ($i in $images) {
            if ($i.Size -ge 256) { $g.DrawImage($i.Bitmap, $x, $y0, 256, 256); $x += 266; continue }
            $g.DrawImageUnscaled($i.Bitmap, $x, $y0)
            if ($i.Size -le 32) { $g.DrawImage($i.Bitmap, $x, $y0 + 70, $i.Size * 4, $i.Size * 4) }
            $x += [math]::Max($i.Size, $(if ($i.Size -le 32) { $i.Size * 4 } else { 0 })) + 12
        }
    }
    $g.Dispose()
    $sheet.Save($Preview, [System.Drawing.Imaging.ImageFormat]::Png)
}
"assets\tidepool.ico, .res and .png written ($($sizes -join ', ') px)"
