# Generates assets/ccx.ico (multi-size, PNG-compressed). Usage: powershell -File tools/make-icon.ps1
Add-Type -AssemblyName System.Drawing
$out = Join-Path $PSScriptRoot '..\assets\ccx.ico'
$sizes = 16,24,32,48,64,128,256
function C($hex){ [System.Drawing.ColorTranslator]::FromHtml($hex) }

function Render($n){
  $bmp = New-Object System.Drawing.Bitmap $n,$n,([System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
  $g = [System.Drawing.Graphics]::FromImage($bmp)
  $g.SmoothingMode = 'AntiAlias'; $g.Clear([System.Drawing.Color]::Transparent)
  # tile
  $r = $n*0.22; $m = if($n -lt 48){0.0}else{$n*0.03}; $w = $n-2*$m
  $p = New-Object System.Drawing.Drawing2D.GraphicsPath
  $p.AddArc($m,$m,2*$r,2*$r,180,90); $p.AddArc($m+$w-2*$r,$m,2*$r,2*$r,270,90)
  $p.AddArc($m+$w-2*$r,$m+$w-2*$r,2*$r,2*$r,0,90); $p.AddArc($m,$m+$w-2*$r,2*$r,2*$r,90,90); $p.CloseFigure()
  $g.FillPath((New-Object System.Drawing.SolidBrush (C '#1d1c1a')),$p)
  if($n -ge 48){ $g.DrawPath((New-Object System.Drawing.Pen (C '#33302c'),([Math]::Max(1,$n/50))),$p) }
  # mark: filled orange square + outlined offset square (same geometry as assets/brand/*.svg; small variant for < 48 px)
  function RR($x,$y,$s,$rad){
    $q = New-Object System.Drawing.Drawing2D.GraphicsPath
    $d = 2*$rad
    $q.AddArc($x,$y,$d,$d,180,90); $q.AddArc($x+$s-$d,$y,$d,$d,270,90); $q.AddArc($x+$s-$d,$y+$s-$d,$d,$d,0,90); $q.AddArc($x,$y+$s-$d,$d,$d,90,90); $q.CloseFigure(); $q
  }
  $k = $n/256.0
  if($n -lt 48){ $fx=30;$fs=128;$ox=98;$os=128;$sw=24 } else { $fx=42;$fs=114;$ox=104;$os=114;$sw=13 }
  $g.FillPath((New-Object System.Drawing.SolidBrush (C '#e8884a')),(RR ($fx*$k) ($fx*$k) ($fs*$k) (30*$k)))
  $pen = New-Object System.Drawing.Pen (C '#d8d3ca'),([Math]::Max(1.5,$sw*$k))
  $half = $sw*$k/2
  $g.DrawPath($pen,(RR ($ox*$k) ($ox*$k) ($os*$k) (30*$k)))
  $g.Dispose(); $bmp
}

$pngs = foreach($s in $sizes){ $b = Render $s; $ms = New-Object IO.MemoryStream; $b.Save($ms,[System.Drawing.Imaging.ImageFormat]::Png); ,$ms.ToArray() }
$fs = [IO.File]::Create((Resolve-Path (Split-Path $out)).Path + '\ccx.ico'); $bw = New-Object IO.BinaryWriter $fs
$bw.Write([uint16]0); $bw.Write([uint16]1); $bw.Write([uint16]$sizes.Count)
$off = 6 + 16*$sizes.Count
for($i=0;$i -lt $sizes.Count;$i++){
  $s=$sizes[$i]; $d = if($s -ge 256){0}else{$s}
  $bw.Write([byte]$d); $bw.Write([byte]$d); $bw.Write([byte]0); $bw.Write([byte]0)
  $bw.Write([uint16]1); $bw.Write([uint16]32); $bw.Write([uint32]$pngs[$i].Length); $bw.Write([uint32]$off)
  $off += $pngs[$i].Length
}
foreach($p in $pngs){ $bw.Write($p) }
$bw.Close(); $fs.Close()
# also a preview PNG
(Render 256).Save((Join-Path (Split-Path $out) 'ccx.png'),[System.Drawing.Imaging.ImageFormat]::Png)
"wrote $out"
