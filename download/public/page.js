// Offers the file for the computer that opened the page. Without this, the
// page offers Windows and lists the rest.
{
  const main = document.getElementById("main"), hint = document.getElementById("hint");
  const agent = navigator.userAgent, touch = navigator.maxTouchPoints > 1;
  const link = (name) => document.querySelector(`.files a[href="/get/${name}"]`);
  const button = (text, name, look) => {
    const a = document.createElement("a");
    a.className = `btn ${look}`;
    a.href = `/get/${name}`;
    a.download = "";
    a.append(text);
    const size = document.createElement("span");
    size.textContent = link(name).querySelector("span").textContent;
    a.append(size);
    return a;
  };
  const mine = (...names) => names.forEach((name) => link(name).closest("li").classList.add("mine"));

  if (/Android|iPhone|iPad/.test(agent) || (/Macintosh/.test(agent) && touch)) {
    const send = document.createElement("button");
    send.className = "btn red";
    send.textContent = "Send the link to my computer";
    send.onclick = async () => {
      const url = location.origin + "/";
      try {
        if (navigator.share) return await navigator.share({ title: "Download Qore Studio", url });
        await navigator.clipboard.writeText(url);
        send.textContent = "Link copied";
      } catch {}
    };
    const all = document.createElement("a");
    all.className = "btn white";
    all.href = "#files";
    all.textContent = "See all downloads";
    main.replaceChildren(send, all);
    hint.textContent = "Qore Studio runs on computers with Windows, Mac or Linux.";
  } else if (/Macintosh/.test(agent)) {
    main.replaceChildren(button("Mac, Apple chip", "qore-macos-arm64.tar.gz", "red"), button("Mac, Intel", "qore-macos-x64.tar.gz", "white"));
    hint.innerHTML = 'Bought after 2020? It most likely has an Apple chip. <a href="#unix">How to start it</a>';
    mine("qore-macos-arm64.tar.gz", "qore-macos-x64.tar.gz");
  } else if (/Linux|X11/.test(agent) && !/CrOS/.test(agent)) {
    const all = document.createElement("a");
    all.className = "btn white";
    all.href = "#files";
    all.textContent = "Windows and Mac";
    main.replaceChildren(button("Download for Linux", "qore-linux-x64.tar.gz", "red"), all);
    hint.innerHTML = 'Needs Ubuntu 24.04, Debian 13 or something as new. <a href="#unix">How to start it</a>';
    mine("qore-linux-x64.tar.gz");
  } else {
    mine("qore-setup.exe");
  }
}
