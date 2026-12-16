using System;
using System.Runtime.InteropServices;
using System.Text;

namespace Lumen.WebView {
    public sealed class WebView : IDisposable {
        private ulong handle;
        [UnmanagedFunctionPointer(CallingConvention.Cdecl)]
        private delegate void Reply(IntPtr data, UIntPtr size, UIntPtr context);
        [DllImport("LumenWebView", CallingConvention = CallingConvention.Cdecl)]
        private static extern ulong lumen_open(byte[] path, UIntPtr len);
        [DllImport("LumenWebView", CallingConvention = CallingConvention.Cdecl)]
        private static extern int lumen_call(ulong id, byte[] data, UIntPtr size, Reply reply, UIntPtr context);
        [DllImport("LumenWebView", CallingConvention = CallingConvention.Cdecl)]
        private static extern int lumen_close(ulong id);
        [DllImport("LumenWebView", CallingConvention = CallingConvention.Cdecl)]
        private static extern uint lumen_abi_version();

        public WebView(string runtime = "") {
            if (lumen_abi_version() != 1) throw new InvalidOperationException("Lumen ABI mismatch");
            byte[] path = Encoding.UTF8.GetBytes(runtime);
            handle = lumen_open(path, (UIntPtr)path.Length);
            if (handle == 0) throw new InvalidOperationException("Lumen startup failed");
        }

        public byte[] Command(string command) {
            byte[] bytes = Encoding.UTF8.GetBytes(command);
            byte[] result = Array.Empty<byte>();
            int code = lumen_call(handle, bytes, (UIntPtr)bytes.Length, (data, length, context) => {
                result = new byte[(int)length.ToUInt32()];
                if (result.Length > 0) Marshal.Copy(data, result, 0, result.Length);
            }, UIntPtr.Zero);
            if (code != 0) throw new InvalidOperationException(Encoding.UTF8.GetString(result));
            return result;
        }

        public void LoadHtml(string html) => Command("html " + html);
        public void LoadUrl(string url) => Command("url " + url);
        public void Attach(IntPtr parent, int x = 0, int y = 0) => Command($"attach {parent.ToInt64()} {x} {y}");
        public void Resize(int width, int height) => Command($"resize {width} {height}");
        public void Show() => Command("show");
        public void Dispose() {
            if (handle != 0 && lumen_close(handle) != 0) throw new InvalidOperationException("Lumen close failed");
            handle = 0;
        }
    }
}
