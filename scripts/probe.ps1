# Run with an active EverWM at 100% and a stationary pointer.
$ErrorActionPreference='Stop'
Add-Type -AssemblyName System.Windows.Forms
Add-Type -ReferencedAssemblies System.Windows.Forms,System.Drawing -TypeDefinition @'
using System;
using System.Windows.Forms;
using System.Runtime.InteropServices;
public class TestWindow:Form {
    public int CursorRequests;
    [StructLayout(LayoutKind.Sequential)] public struct Info {
        public int cbSize, flags;
        public IntPtr cursor;
        public System.Drawing.Point position;
    }
    [DllImport("user32.dll")] static extern bool GetCursorInfo(ref Info ci);
    public static bool IsText(){
        Info ci=new Info();
        ci.cbSize=Marshal.SizeOf(ci);
        return GetCursorInfo(ref ci) && ci.cursor==Cursors.IBeam.Handle;
    }
    [DllImport("user32.dll",CharSet=CharSet.Unicode)] public static extern IntPtr FindWindow(string name,string title);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
    [DllImport("user32.dll")] public static extern bool PostMessage(IntPtr h,int msg,IntPtr w,IntPtr l);
    [DllImport("user32.dll")] public static extern IntPtr WindowFromPoint(System.Drawing.Point p);
    protected override void WndProc(ref Message m) {
        if(m.Msg==32 && WindowFromPoint(Cursor.Position)==Handle){
            CursorRequests++;
        }
        base.WndProc(ref m);
    }
}
'@
function Wait-ForPaint([int]$ms) {
    $clock=[Diagnostics.Stopwatch]::StartNew()
    while($clock.ElapsedMilliseconds -lt $ms){
        [Windows.Forms.Application]::DoEvents()
        Start-Sleep -Milliseconds 5
    }
}
function New-Probe([int]$x,[int]$y){
    $form=New-Object TestWindow
    $form.StartPosition='Manual'
    $form.Text='EverWM placement probe'
    $form.SetBounds($x,$y,440,280)
    $form.Show()
    Wait-ForPaint 480
    return $form
}
$canvas=[TestWindow]::FindWindow('EverWM.Canvas.v1','EverWM.Canvas.v1')
if ($canvas -eq [IntPtr]::Zero -or [TestWindow]::IsWindowVisible($canvas)) {throw 'Start at 100%'}
function Switch-Overview {
    [void][TestWindow]::PostMessage($canvas,0x8014,[IntPtr]1,[IntPtr]0)
    Wait-ForPaint 450
}
$work=[Windows.Forms.Screen]::FromPoint([Windows.Forms.Cursor]::Position).WorkingArea
$old=[Windows.Forms.Cursor]::Position
$off=[Windows.Forms.SystemInformation]::VirtualScreen.Right+3000
try {
    $a=New-Probe $off 50
    $b=New-Probe $off 50
    $bounds=$a.Bounds
    $bounds.Inflate(12,12)
    $normal=$work.Contains($b.Bounds) -and !$bounds.IntersectsWith($b.Bounds)
    Write-Output "window spacing=$normal first=$($a.Bounds) second=$($b.Bounds)"
    $old=[Windows.Forms.Cursor]::Position
    $b.Location=[Drawing.Point]::new(($old.X-210),($old.Y-130))
    $b.TopMost=$true
    $b.Cursor=[Windows.Forms.Cursors]::IBeam
    $b.Activate()
    Wait-ForPaint 250
    Write-Output "before cursor=$([Windows.Forms.Cursor]::Position) target=$($b.Handle) hit=$([TestWindow]::WindowFromPoint([Windows.Forms.Cursor]::Position)) requests=$($b.CursorRequests) bounds=$($b.Bounds)"
    Switch-Overview
    if(![TestWindow]::IsWindowVisible($canvas)){throw 'Overview did not open'}
    $c=New-Probe $off 50
    $overview=$work.Contains($c.Bounds)
    Write-Output "visible on opening in overview=$overview third=$($c.Bounds)"
    $c.Close()
    Wait-ForPaint 220
    $old=[Windows.Forms.Cursor]::Position
    $b.Location=[Drawing.Point]::new(($old.X-210),($old.Y-130))
    Wait-ForPaint 40
    $b.CursorRequests=0
    Switch-Overview
    if ([TestWindow]::WindowFromPoint([Windows.Forms.Cursor]::Position) -ne $b.Handle) {
        throw "Inconclusive: pointer $([Windows.Forms.Cursor]::Position) outside $($b.Bounds), hit=$([TestWindow]::WindowFromPoint([Windows.Forms.Cursor]::Position))"
    }
    $hover=($b.CursorRequests -gt 0 -and [TestWindow]::IsText())
    Write-Output "after cursor=$([Windows.Forms.Cursor]::Position) hit=$([TestWindow]::WindowFromPoint([Windows.Forms.Cursor]::Position)) bounds=$($b.Bounds) canvas=$([TestWindow]::IsWindowVisible($canvas))"
    Write-Output "cursor refreshed after overview=$hover requests=$($b.CursorRequests)"
    if(!$normal -or !$overview -or !$hover){throw 'Placement or cursor regression'}
} finally {
    if([TestWindow]::IsWindowVisible($canvas)){Switch-Overview}
    foreach($w in @($a,$b,$c)){if ($w) {$w.Dispose()}}
}
