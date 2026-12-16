[Setup]
AppId=TonhoStudios.LumenWebView
AppName=Lumen WebView
AppVersion={#Version}
AppPublisher=TonhoStudios
DefaultDirName={localappdata}\Lumen\Runtime
PrivilegesRequired=lowest
DisableProgramGroupPage=yes
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
Compression=lzma2
SolidCompression=yes
OutputBaseFilename=LumenWebView-Setup
UninstallDisplayName=Lumen WebView Runtime
UninstallDisplayIcon={app}\LumenWebView.exe
[Files]
Source: "{#Payload}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs
