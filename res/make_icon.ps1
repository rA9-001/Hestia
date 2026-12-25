# Draws res/hestia.ico: a flame in the colours of the window.
Add-Type -AssemblyName System.Drawing, PresentationCore, WindowsBase

$outer = [Drawing.Color]::FromArgb(242, 125, 48)
$inner = [Drawing.Color]::FromArgb(255, 214, 138)

function New-Flame($g, $s, $color, $cx, $base, $w, $h) {
    # Control points as fractions of the flame's own box, starting at the tip.
    $points = @(
        @(0.10,-1.00), @(0.16,-0.72), @(0.50,-0.62), @(0.50,-0.30),
        @(0.50,-0.10), @(0.28, 0.00), @(0.00, 0.00),
        @(-0.28,0.00), @(-0.50,-0.10), @(-0.50,-0.32),
        @(-0.50,-0.52), @(-0.34,-0.58), @(-0.28,-0.74),
        @(-0.16,-0.66), @(-0.14,-0.62), @(-0.12,-0.54),
        @(0.02,-0.66), @(0.10,-0.80), @(0.10,-1.00)
    ) | ForEach-Object { New-Object Drawing.PointF (($cx + $_[0] * $w) * $s), (($base + $_[1] * $h) * $s) }
    $path = New-Object Drawing.Drawing2D.GraphicsPath
    $path.AddBeziers([Drawing.PointF[]]$points)
    $brush = New-Object Drawing.SolidBrush $color
    $g.FillPath($brush, $path)
    $brush.Dispose(); $path.Dispose()
}

# Small images are plain bitmaps, as Windows needs its image codecs for PNG and
# keeps them in memory. The large ones show up in Explorer, and in the tray only
# from 200 % scaling on.
function Get-Dib($bitmap) {
    $size = $bitmap.Width
    $out = New-Object IO.MemoryStream
    $writer = New-Object IO.BinaryWriter $out
    $writer.Write([int]40); $writer.Write([int]$size); $writer.Write([int](2 * $size))
    $writer.Write([int16]1); $writer.Write([int16]32)
    $writer.Write((New-Object byte[] 24))
    foreach ($y in ($size - 1)..0) {
        foreach ($x in 0..($size - 1)) { $writer.Write($bitmap.GetPixel($x, $y).ToArgb()) }
    }
    # The mask for displays without transparency, one bit per pixel in rows of 32.
    $writer.Write((New-Object byte[] ([math]::Ceiling($size / 32) * 4 * $size)))
    , $out.ToArray()
}

# With only two colours and their soft edges, 64 shades are plenty and save a third.
function Get-Png($bitmap) {
    $shades = foreach ($i in 0..31) {
        [Windows.Media.Color]::FromArgb([math]::Round($i * 255 / 31), $outer.R, $outer.G, $outer.B)
    }
    $shades += foreach ($i in 1..32) {
        $mixed = foreach ($part in 'R', 'G', 'B') {
            [byte][math]::Round($outer.$part + ($inner.$part - $outer.$part) * $i / 32)
        }
        [Windows.Media.Color]::FromArgb(255, $mixed[0], $mixed[1], $mixed[2])
    }
    $palette = New-Object Windows.Media.Imaging.BitmapPalette (, [Windows.Media.Color[]]$shades)
    $size = $bitmap.Width
    $indices = New-Object byte[] ($size * $size)
    foreach ($y in 0..($size - 1)) {
        foreach ($x in 0..($size - 1)) {
            $pixel = $bitmap.GetPixel($x, $y)
            $indices[$y * $size + $x] = if ($pixel.A -lt 255) {
                [math]::Round($pixel.A * 31 / 255)
            } else {
                31 + [math]::Round(($pixel.B - $outer.B) * 32 / ($inner.B - $outer.B))
            }
        }
    }
    $format = [Windows.Media.PixelFormats]::Indexed8
    $source = [Windows.Media.Imaging.BitmapSource]::Create($size, $size, 96, 96, $format, $palette, $indices, $size)
    $encoder = New-Object Windows.Media.Imaging.PngBitmapEncoder
    $encoder.Frames.Add([Windows.Media.Imaging.BitmapFrame]::Create($source))
    $out = New-Object IO.MemoryStream
    $encoder.Save($out)
    , $out.ToArray()
}

$images = foreach ($size in 16, 20, 24, 32, 48, 256) {
    $bitmap = New-Object Drawing.Bitmap $size, $size
    $g = [Drawing.Graphics]::FromImage($bitmap)
    $g.SmoothingMode = 'AntiAlias'
    $g.PixelOffsetMode = 'HighQuality'
    New-Flame $g $size $outer 0.5 0.98 0.80 0.96
    New-Flame $g $size $inner 0.5 0.98 0.40 0.46
    $data = if ($size -le 24) { Get-Dib $bitmap } else { Get-Png $bitmap }
    $g.Dispose(); $bitmap.Dispose()
    , @($size, $data)
}

$out = New-Object IO.BinaryWriter ([IO.File]::Create("$PSScriptRoot\hestia.ico"))
$out.Write([uint16]0); $out.Write([uint16]1); $out.Write([uint16]$images.Count)
$offset = 6 + 16 * $images.Count
foreach ($image in $images) {
    $size, $data = $image
    $out.Write([byte]($size % 256)); $out.Write([byte]($size % 256))
    $out.Write([byte]0); $out.Write([byte]0)
    $out.Write([uint16]1); $out.Write([uint16]32)
    $out.Write([uint32]$data.Length); $out.Write([uint32]$offset)
    $offset += $data.Length
}
foreach ($image in $images) { $out.Write([byte[]]$image[1]) }
$out.Close()
