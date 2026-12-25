# Draws res/hestia.ico: a flame in the colours of the window.
Add-Type -AssemblyName System.Drawing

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

$images = foreach ($size in 16, 20, 24, 32, 48, 256) {
    $bitmap = New-Object Drawing.Bitmap $size, $size
    $g = [Drawing.Graphics]::FromImage($bitmap)
    $g.SmoothingMode = 'AntiAlias'
    $g.PixelOffsetMode = 'HighQuality'
    New-Flame $g $size ([Drawing.Color]::FromArgb(242, 125, 48)) 0.5 0.98 0.80 0.96
    New-Flame $g $size ([Drawing.Color]::FromArgb(255, 214, 138)) 0.5 0.98 0.40 0.46
    $stream = New-Object IO.MemoryStream
    $bitmap.Save($stream, [Drawing.Imaging.ImageFormat]::Png)
    $g.Dispose(); $bitmap.Dispose()
    , @($size, $stream.ToArray())
}

$out = New-Object IO.BinaryWriter ([IO.File]::Create("$PSScriptRoot\hestia.ico"))
$out.Write([uint16]0); $out.Write([uint16]1); $out.Write([uint16]$images.Count)
$offset = 6 + 16 * $images.Count
foreach ($image in $images) {
    $size, $png = $image
    $out.Write([byte]($size % 256)); $out.Write([byte]($size % 256))
    $out.Write([byte]0); $out.Write([byte]0)
    $out.Write([uint16]1); $out.Write([uint16]32)
    $out.Write([uint32]$png.Length); $out.Write([uint32]$offset)
    $offset += $png.Length
}
foreach ($image in $images) { $out.Write([byte[]]$image[1]) }
$out.Close()
