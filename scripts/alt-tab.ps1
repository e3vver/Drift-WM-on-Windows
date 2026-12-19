# Interactive regression test. Use an idle Windows desktop at 100% with EverWM active.
$ErrorActionPreference='Stop'
Add-Type -AssemblyName System.Windows.Forms
Add-Type @'
using System;
using System.Runtime.InteropServices;
public static class SwitchKeys {
    [DllImport("user32.dll")] static extern void keybd_event(byte vk,byte scan,uint flags, UIntPtr info);
    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] static extern short GetAsyncKeyState(int vk);
    [DllImport("user32.dll",CharSet=CharSet.Unicode)] public static extern IntPtr FindWindow(string cls,string title);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
    [DllImport("user32.dll")] public static extern bool PostMessage(IntPtr h,int msg,IntPtr w,IntPtr l);
    public static void Down(){
        foreach(int k in new int[]{9,16,17,18,91,92}) if(GetAsyncKeyState(k)<0) throw new Exception("Modifier in use");
        keybd_event(18,0,0,UIntPtr.Zero);keybd_event(9,0,0,UIntPtr.Zero);
    }
    public static void Up(){keybd_event(9,0,2,UIntPtr.Zero);keybd_event(18,0,2,UIntPtr.Zero);}
}
'@
function Wait-SwitchProbe([int]$ms) {
    $t=[Diagnostics.Stopwatch]::StartNew()
    while ($t.ElapsedMilliseconds -lt $ms){[Windows.Forms.Application]::DoEvents();Start-Sleep -Milliseconds 3}
}
$canvas=[SwitchKeys]::FindWindow('EverWM.Canvas.v1','EverWM.Canvas.v1')
if ($canvas -eq [IntPtr]::Zero -or [SwitchKeys]::IsWindowVisible($canvas)) {throw 'Start at 100%'}
$work=[Windows.Forms.Screen]::PrimaryScreen.WorkingArea
$x=[int](($work.Left+$work.Right)/2)-180
$y=[int](($work.Top+$work.Bottom)/2)-120
function Test-Switch($from,$to,[int]$delay) {
    if ([SwitchKeys]::GetForegroundWindow() -ne $from.Handle){throw 'Foreground changed'}
    [SwitchKeys]::Down()
    try {if($delay){Wait-SwitchProbe $delay}} finally {[SwitchKeys]::Up()}
    Wait-SwitchProbe 430
    $selected=([SwitchKeys]::GetForegroundWindow() -eq $to.Handle)
    $overview=[SwitchKeys]::IsWindowVisible($canvas)
    $centered=[Math]::Abs($to.Left-$x) -le 2 -and [Math]::Abs($to.Top-$y) -le 2
    Write-Output "delay=$delay selected=$selected centered=$centered overview=$overview actual=$($to.Location) wanted=$x,$y"
    if(!$selected -or !$centered -or $overview){throw 'Alt+Tab regression'}
}
$a=New-Object Windows.Forms.Form
$b=New-Object Windows.Forms.Form
try {
    foreach ($f in @($a,$b)) {
        $f.Text='EverWM switch probe'
        $f.Size=[Drawing.Size]::new(360,240)
        $f.Show()
        Wait-SwitchProbe 260
    }
    $a.Location=[Drawing.Point]::new($x,$y)
    $b.Location=[Drawing.Point]::new(($x+310),($y-90))
    $a.Activate()
    Wait-SwitchProbe 230
    Test-Switch $a $b 190
    Test-Switch $b $a 0
    [void][SwitchKeys]::PostMessage($canvas,0x8014,[IntPtr]1,[IntPtr]0)
    Wait-SwitchProbe 310
    if (![SwitchKeys]::IsWindowVisible($canvas)){throw 'Overview did not open'}
    Test-Switch $a $b 170
    Test-Switch $b $a 0
    $b.WindowState = [Windows.Forms.FormWindowState]::Minimized
    Wait-SwitchProbe 270
    Test-Switch $a $b 190
    Test-Switch $b $a 0
} finally {
    if ([SwitchKeys]::IsWindowVisible($canvas)){[void][SwitchKeys]::PostMessage($canvas,0x8014,[IntPtr]1,[IntPtr]0)}
    $a.Dispose()
    $b.Dispose()
}
