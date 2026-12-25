# Draws res/atropos.ico: shears that cut a red thread, in the colours of the window.
Add-Type -AssemblyName System.Drawing

function New-Point($x, $y, $s) { New-Object Drawing.PointF ($x * $s), ($y * $s) }

function New-Pen($r, $g, $b, $width) {
    $pen = New-Object Drawing.Pen ([Drawing.Color]::FromArgb($r, $g, $b)), $width
    $pen.StartCap = $pen.EndCap = 'Round'
    $pen
}

$images = foreach ($size in 16, 20, 24, 32, 48, 256) {
    $bitmap = New-Object Drawing.Bitmap $size, $size
    $g = [Drawing.Graphics]::FromImage($bitmap)
    $g.SmoothingMode = 'AntiAlias'
    $g.PixelOffsetMode = 'HighQuality'

    # A dark tile, so that the shears stand out on every background.
    $corner = 0.4 * $size
    $edge = $size - $corner
    $tile = New-Object Drawing.Drawing2D.GraphicsPath
    $tile.AddArc(0, 0, $corner, $corner, 180, 90)
    $tile.AddArc($edge, 0, $corner, $corner, 270, 90)
    $tile.AddArc($edge, $edge, $corner, $corner, 0, 90)
    $tile.AddArc(0, $edge, $corner, $corner, 90, 90)
    $tile.CloseFigure()
    $g.FillPath((New-Object Drawing.SolidBrush ([Drawing.Color]::FromArgb(30, 30, 38))), $tile)

    # The two ends of the thread, hanging down where it is cut.
    $thread = New-Pen 224 58 72 (0.085 * $size)
    foreach ($side in 0, 1) {
        $points = @(0.07, 0.30), @(0.18, 0.24), @(0.27, 0.27), @(0.33, 0.40) | ForEach-Object {
            New-Point ([Math]::Abs($side - $_[0])) $_[1] $size
        }
        $g.DrawBezier($thread, $points[0], $points[1], $points[2], $points[3])
    }

    $blade = New-Pen 236 234 240 (0.095 * $size)
    $handle = New-Pen 236 234 240 (0.075 * $size)
    foreach ($side in 0, 1) {
        $tip = New-Point ([Math]::Abs($side - 0.36)) 0.13 $size
        $end = New-Point ([Math]::Abs($side - 0.62)) 0.66 $size
        $g.DrawLine($blade, $tip, $end)
        $ring = 0.20 * $size
        $middle = [Math]::Abs($side - 0.32) * $size
        $g.DrawEllipse($handle, $middle - $ring / 2, 0.76 * $size - $ring / 2, $ring, $ring)
    }

    $stream = New-Object IO.MemoryStream
    $bitmap.Save($stream, [Drawing.Imaging.ImageFormat]::Png)
    $g.Dispose(); $bitmap.Dispose()
    , @($size, $stream.ToArray())
}

$out = New-Object IO.BinaryWriter ([IO.File]::Create("$PSScriptRoot\atropos.ico"))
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
