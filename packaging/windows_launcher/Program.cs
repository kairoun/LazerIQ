using System.Diagnostics;

namespace LazerIQLauncher;

internal static class Program
{
    [STAThread]
    private static int Main(string[] args)
    {
        string localApp = Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData);
        string dataDir = Environment.GetEnvironmentVariable("LAZERIQ_DATA_DIR") ?? "";
        if (string.IsNullOrWhiteSpace(dataDir))
            dataDir = Path.Combine(localApp, "LAZERIQ", "data");

        try
        {
            Directory.CreateDirectory(dataDir);
            string exeDir = AppContext.BaseDirectory.TrimEnd(Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar);
            string exePath = Environment.ProcessPath ?? Path.Combine(exeDir, "LAZERIQ.exe");
            string pyDir = Path.Combine(exeDir, "python");
            string appDir = Path.Combine(exeDir, "app");
            string bridgePath = Path.Combine(exeDir, "realm_bridge", "RealmBridge.exe");

            bool useConsole = args.Any(a => a.Equals("--console", StringComparison.OrdinalIgnoreCase));
            string pyBin = Path.Combine(pyDir, useConsole ? "python.exe" : "pythonw.exe");
            if (!File.Exists(pyBin))
                pyBin = Path.Combine(pyDir, "python.exe");

            if (!File.Exists(pyBin))
            {
                File.WriteAllText(Path.Combine(dataDir, "launcher_error.txt"), $"Python binary not found at: {pyBin}");
                return 2;
            }

            var psi = new ProcessStartInfo
            {
                FileName = pyBin,
                WorkingDirectory = appDir,
                UseShellExecute = false,
                CreateNoWindow = !useConsole,
            };

            psi.ArgumentList.Add("-m");
            psi.ArgumentList.Add("backend.launcher");
            foreach (string arg in args)
            {
                if (!arg.Equals("--console", StringComparison.OrdinalIgnoreCase))
                    psi.ArgumentList.Add(arg);
            }

            psi.Environment["LAZERIQ_PACKAGED"] = "1";
            psi.Environment["LAZERIQ_LAUNCHER_EXE"] = exePath;
            psi.Environment["LAZERIQ_REALM_BRIDGE"] = bridgePath;
            psi.Environment["PYTHONHOME"] = pyDir;
            psi.Environment["PYTHONPATH"] = appDir;
            psi.Environment["PYTHONDONTWRITEBYTECODE"] = "1";
            psi.Environment["PYTHONUTF8"] = "1";
            psi.Environment["LAZERIQ_DATA_DIR"] = dataDir;

            if (string.IsNullOrWhiteSpace(Environment.GetEnvironmentVariable("LAZERIQ_BIN_DIR")))
                psi.Environment["LAZERIQ_BIN_DIR"] = Path.Combine(localApp, "LAZERIQ", "bin");

            // Prepend bundled Python dirs to PATH so python312.dll and native extension DLLs resolve reliably
            string curPath = Environment.GetEnvironmentVariable("PATH") ?? "";
            string pyDlls = Path.Combine(pyDir, "DLLs");
            string pyScripts = Path.Combine(pyDir, "Scripts");
            psi.Environment["PATH"] = $"{pyDir};{pyDlls};{pyScripts};{curPath}";

            Process.Start(psi);
            return 0;
        }
        catch (Exception ex)
        {
            try
            {
                Directory.CreateDirectory(dataDir);
                File.WriteAllText(Path.Combine(dataDir, "launcher_error.txt"), ex.ToString());
            }
            catch { }
            return 1;
        }
    }
}
