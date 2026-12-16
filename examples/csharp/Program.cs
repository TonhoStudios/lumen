using Lumen.WebView;
using System.Text;
using var view = new WebView();
view.LoadHtml("<title>DotNet</title>");
if (Encoding.UTF8.GetString(view.Command("title")) != "DotNet") return 1;
return 0;
