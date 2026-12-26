<#
.SYNOPSIS
    Enables NVIDIA Resizable BAR (ReBAR) on the existing `larp` NVIDIA DRS profile for `vodka.exe` (GTA VI).
    Applies the exact same official Rockstar RAGE settings NVIDIA uses for Red Dead Redemption 2 (`RDR2.exe`):
      - rBAR - Feature    (0x000F00BA) = 0x1 (Enabled)
      - rBAR - Options    (0x000F00BB) = 0x1
      - rBAR - Size Limit (0x000F00FF) = 0x40000000 (1 GB)
.NOTES
    Must be run from an elevated (Administrator) PowerShell prompt, otherwise NVAPI returns -137 (NVAPI_INVALID_USER_PRIVILEGE).
#>

$isAdmin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
if (-not $isAdmin) {
    Write-Host "Re-launching elevated (UAC) to write NVIDIA DRS profile..." -ForegroundColor Yellow
    Start-Process -FilePath "powershell.exe" -Verb RunAs -Wait -ArgumentList @(
        "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", "`"$PSCommandPath`""
    )
    exit $LASTEXITCODE
}

$cs = @'
using System;
using System.Runtime.InteropServices;

public static class NvDrsEnableVodkaRbar {
    [DllImport("nvapi64.dll", EntryPoint = "nvapi_QueryInterface", CallingConvention = CallingConvention.Cdecl)]
    private static extern IntPtr QueryInterface(uint id);

    [UnmanagedFunctionPointer(CallingConvention.Cdecl)] private delegate int InitDel();
    [UnmanagedFunctionPointer(CallingConvention.Cdecl)] private delegate int CreateSessionDel(out IntPtr hSession);
    [UnmanagedFunctionPointer(CallingConvention.Cdecl)] private delegate int DestroySessionDel(IntPtr hSession);
    [UnmanagedFunctionPointer(CallingConvention.Cdecl)] private delegate int LoadSettingsDel(IntPtr hSession);
    [UnmanagedFunctionPointer(CallingConvention.Cdecl)] private delegate int SaveSettingsDel(IntPtr hSession);
    [UnmanagedFunctionPointer(CallingConvention.Cdecl)] private delegate int FindAppDel(IntPtr hSession, [MarshalAs(UnmanagedType.LPWStr)] string appName, out IntPtr hProfile, IntPtr pApp);
    [UnmanagedFunctionPointer(CallingConvention.Cdecl)] private delegate int SetSettingDel(IntPtr hSession, IntPtr hProfile, IntPtr pSetting);
    [UnmanagedFunctionPointer(CallingConvention.Cdecl)] private delegate int GetSettingDel(IntPtr hSession, IntPtr hProfile, uint settingId, IntPtr pSetting);

    public static int Run() {
        var init = Marshal.GetDelegateForFunctionPointer<InitDel>(QueryInterface(0x0150E828));
        int st = init();
        if (st != 0) { Console.WriteLine("NvAPI_Initialize failed: " + st); return 1; }

        var createSession = Marshal.GetDelegateForFunctionPointer<CreateSessionDel>(QueryInterface(0x0694D52E));
        var destroySession = Marshal.GetDelegateForFunctionPointer<DestroySessionDel>(QueryInterface(0xDAD9CFF8));
        var loadSettings = Marshal.GetDelegateForFunctionPointer<LoadSettingsDel>(QueryInterface(0x375DBD6B));
        var saveSettings = Marshal.GetDelegateForFunctionPointer<SaveSettingsDel>(QueryInterface(0xFCBC7E14));
        var findApp = Marshal.GetDelegateForFunctionPointer<FindAppDel>(QueryInterface(0xEEE566B2));
        var setSetting = Marshal.GetDelegateForFunctionPointer<SetSettingDel>(QueryInterface(0x577DD202));
        var getSetting = Marshal.GetDelegateForFunctionPointer<GetSettingDel>(QueryInterface(0x73BF8338));

        IntPtr hSession;
        createSession(out hSession);
        loadSettings(hSession);

        IntPtr pApp = Marshal.AllocHGlobal(16384);
        for (int i = 0; i < 16384; i++) Marshal.WriteByte(pApp, i, 0);
        Marshal.WriteInt32(pApp, 0, (1 << 16) | 12296);
        IntPtr hProf;
        int r = findApp(hSession, "vodka.exe", out hProf, pApp);
        if (r != 0) {
            Console.WriteLine("FindApp(vodka.exe) failed: " + r);
            Marshal.FreeHGlobal(pApp);
            destroySession(hSession);
            return 2;
        }

        uint[] ids = { 0x000F00BA, 0x000F00BB, 0x000F00FF };
        uint[] vals = { 0x1, 0x1, 0x40000000 };
        IntPtr pSet = Marshal.AllocHGlobal(16384);
        bool ok = true;
        for (int k = 0; k < ids.Length; k++) {
            for (int i = 0; i < 16384; i++) Marshal.WriteByte(pSet, i, 0);
            Marshal.WriteInt32(pSet, 0, (1 << 16) | 12320); // NVDRS_SETTING_VER1
            Marshal.WriteInt32(pSet, 4100, (int)ids[k]);    // settingId
            Marshal.WriteInt32(pSet, 4104, 0);              // NVDRS_DWORD_TYPE
            Marshal.WriteInt32(pSet, 8220, (int)vals[k]);   // u32CurrentValue
            int rs = setSetting(hSession, hProf, pSet);
            Console.WriteLine("SetSetting(0x" + ids[k].ToString("X8") + " = 0x" + vals[k].ToString("X") + "): " + rs);
            if (rs != 0) ok = false;
        }

        int rsave = saveSettings(hSession);
        Console.WriteLine("DRS_SaveSettings: " + rsave);
        if (rsave != 0) ok = false;

        loadSettings(hSession);
        findApp(hSession, "vodka.exe", out hProf, pApp);
        for (int k = 0; k < ids.Length; k++) {
            for (int i = 0; i < 16384; i++) Marshal.WriteByte(pSet, i, 0);
            Marshal.WriteInt32(pSet, 0, (1 << 16) | 12320);
            int rg = getSetting(hSession, hProf, ids[k], pSet);
            uint curVal = (uint)Marshal.ReadInt32(pSet, 8220);
            Console.WriteLine("Verify(0x" + ids[k].ToString("X8") + "): status=" + rg + " val=0x" + curVal.ToString("X"));
        }

        Marshal.FreeHGlobal(pSet);
        Marshal.FreeHGlobal(pApp);
        destroySession(hSession);
        return ok ? 0 : 3;
    }
}
'@
Add-Type -TypeDefinition $cs -Language CSharp
$code = [NvDrsEnableVodkaRbar]::Run()
exit $code
