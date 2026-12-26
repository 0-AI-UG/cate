//! An HTML file of the workspace, opened from the Editor.

use super::*;

#[test]
fn an_html_file_opens_from_the_editor_in_a_browser_with_its_links() {
    let mut public = Public::open("public-html-file", &[], |_| Answer::Page(String::new()));
    let folder = public.app.project();
    fs::create_dir(folder.join("site")).unwrap();
    let script = "document.title = 'With its script'";
    fs::write(folder.join("site/title.js"), script).unwrap();
    let page = "<title>From disk</title><p>Written by hand<script src=title.js></script>";
    fs::write(folder.join("site/a page.html"), page).unwrap();
    public.open_reader();
    public.run("\"$CATE\" editor open 'site/a page.html'\n");
    public.app.click("AXRadioButton", "a page.html");
    public.app.click("AXButton", "Open in browser");
    public.app.click("AXMenuItem", "New Browser");
    // The tab takes the title the page's own script sets.
    public.app.wait_element("AXButton", "With its script");
}
