package io.github.tonhostudios.lumen;

import java.io.*;
import java.nio.file.*;
import static java.nio.charset.StandardCharsets.UTF_8;

/** One Lumen runtime process per view. Close it with try-with-resources. */
public final class WebView implements AutoCloseable {
    private final Process process;
    private final DataInputStream in;
    private final DataOutputStream out;

    private static Path discover() throws IOException {
        String path = System.getenv("LUMEN_RUNTIME");
        if (path != null) return Path.of(path);
        boolean win = File.separatorChar == 92;
        String exe = win ? "LumenWebView.exe" : "lumen-webview";
        try {
            Path jar = Path.of(WebView.class.getProtectionDomain().getCodeSource().getLocation().toURI());
            Path portable = (Files.isDirectory(jar) ? jar : jar.getParent()).resolve("Lumen").resolve(exe);
            if (Files.isRegularFile(portable)) return portable;
        } catch (java.net.URISyntaxException ex) { throw new IOException(ex); }
        return win ? Path.of(System.getenv("LOCALAPPDATA"),"Lumen","Runtime",exe)
                   : Path.of("/opt/lumen/runtime",exe);
    }
    public WebView() throws IOException { this(discover()); }
    public WebView(Path runtime) throws IOException {
        process = new ProcessBuilder(runtime.toAbsolutePath().toString(),"--stdio")
            .redirectError(ProcessBuilder.Redirect.INHERIT).start();
        in = new DataInputStream(process.getInputStream());
        out = new DataOutputStream(process.getOutputStream());
        try {
            if (!new String(command("version"),UTF_8).startsWith("1 ")) throw new IOException("Lumen ABI mismatch");
        } catch (IOException ex) { process.destroy(); throw ex; }
    }
    public synchronized byte[] command(String command) throws IOException {
        byte[] bytes = command.getBytes(UTF_8);
        if (bytes.length == 0 || bytes.length > 4194336) throw new IOException("Invalid command length");
        out.writeInt(Integer.reverseBytes(bytes.length));
        out.write(bytes);
        out.flush();
        int size = Integer.reverseBytes(in.readInt());
        if (size < 1 || size > 72*1024*1024) throw new IOException("Invalid Lumen response");
        int status = in.readUnsignedByte();
        byte[] body = new byte[size-1];
        in.readFully(body);
        if (status != 0) throw new IOException(new String(body, UTF_8));
        return body;
    }
    public void loadHTML(String html) throws IOException {command("html " + html);}
    public void loadURL(String url) throws IOException {command("url " + url);}
    public void show() throws IOException {command("show");}
    public synchronized void close() throws IOException {
        out.close();
        try { if (!process.waitFor(5, java.util.concurrent.TimeUnit.SECONDS)) process.destroy(); }
        catch (InterruptedException ex) {process.destroy();Thread.currentThread().interrupt();}
        finally {in.close();}
    }
}
