import io.github.tonhostudios.lumen.WebView;
import static java.nio.charset.StandardCharsets.UTF_8;
class Host {
    public static void main(String[] args) throws Exception {
        try (WebView view = new WebView()) {
            view.loadHTML("<title>Java</title>");
            if (!new String(view.command("title"), UTF_8).equals("Java")) throw new AssertionError();
        }
    }
}
