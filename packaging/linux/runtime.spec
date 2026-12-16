Name: lumen-webview-runtime
Version: %{lumen_version}
Release: 1
License: Apache-2.0
Summary: Experimental Lumen WebView runtime
%description
Isolated Lumen HTML runtime with a native client library.
%install
mkdir -p %{buildroot}/opt/lumen/runtime
cp -a "%{payload}/." %{buildroot}/opt/lumen/runtime/
%files
/opt/lumen/runtime
