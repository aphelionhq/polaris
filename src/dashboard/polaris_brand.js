(function () {
  "use strict";

  var REPO_URL = "https://github.com/aphelion31/polaris";

  var applying = false;

  function applyBranding() {
    if (applying) return;
    applying = true;
    try {
      applyBrandingInner();
    } finally {
      applying = false;
    }
  }

  function applyBrandingInner() {
    if (document.title && document.title.indexOf("9Router") !== -1) {
      document.title = document.title.replace(/9Router/g, "Polaris");
    }

    var links = document.querySelectorAll('a[href*="aphelion31/9router"]');
    for (var i = 0; i < links.length; i++) {
      links[i].setAttribute("href", REPO_URL);
      if (links[i].getAttribute("aria-label") === "9Router on GitHub") {
        links[i].setAttribute("aria-label", "Polaris on GitHub");
      }
      if (links[i].getAttribute("title") === "9Router on GitHub") {
        links[i].setAttribute("title", "Polaris on GitHub");
      }
    }

    // Sidebar brand logo + title
    var brandLinks = document.querySelectorAll(
      'aside a[href="/dashboard/"], aside a[href="/dashboard"], aside a[href$="/dashboard/"], aside a[href$="/dashboard"]'
    );
    for (var j = 0; j < brandLinks.length; j++) {
      var link = brandLinks[j];
      var icons = link.querySelectorAll("span.material-symbols-outlined");
      for (var k = 0; k < icons.length; k++) {
        if (icons[k].textContent && icons[k].textContent.trim() === "hub") {
          var box = icons[k].parentElement;
          if (box && !box.querySelector("img[data-polaris-logo]")) {
            box.className = "flex items-center justify-center size-9 rounded-[10px] shrink-0 overflow-hidden";
            box.innerHTML = '<img src="/favicon.svg" alt="Polaris" data-polaris-logo="1" style="width:36px;height:36px;border-radius:10px;display:block;object-fit:contain">';
          }
        }
      }
      var headings = link.querySelectorAll("h1");
      for (var h = 0; h < headings.length; h++) {
        if (headings[h].textContent && headings[h].textContent.trim() === "9Router") {
          headings[h].textContent = "Polaris";
        }
      }
    }

    // Login page logo + title
    if (
      window.location &&
      (window.location.pathname.indexOf("/login") === 0 || /\/login(?:\/|$)/.test(window.location.pathname))
    ) {
      var h1s = document.querySelectorAll("h1");
      for (var m = 0; m < h1s.length; m++) {
        var h1Text = h1s[m].textContent ? h1s[m].textContent.trim() : "";
        if (h1Text === "9Router" || h1Text === "Polaris") {
          if (h1Text === "9Router") {
            h1s[m].textContent = "Polaris";
          }
          var parent = h1s[m].parentElement;
          if (parent && !parent.querySelector("img[data-polaris-login-logo]")) {
            var img = document.createElement("img");
            img.src = "/favicon.svg";
            img.alt = "Polaris";
            img.setAttribute("data-polaris-login-logo", "1");
            img.style.cssText = "width:64px;height:64px;border-radius:16px;margin:0 auto 12px;display:block;object-fit:contain";
            parent.insertBefore(img, h1s[m]);
          }
        }
      }
    }

    // Footer text
    var footers = document.querySelectorAll("footer");
    for (var f = 0; f < footers.length; f++) {
      if (footers[f].textContent && footers[f].textContent.indexOf("9Router. Built with Rust") !== -1) {
        var walker = document.createTreeWalker(footers[f], NodeFilter.SHOW_TEXT, null);
        var node;
        while ((node = walker.nextNode())) {
          if (node.nodeValue && node.nodeValue.indexOf("9Router") !== -1) {
            node.nodeValue = node.nodeValue.replace(/9Router/g, "Polaris");
          }
        }
      }
    }
  }

  function init() {
    applyBranding();
    if (!document.body || typeof MutationObserver === "undefined") return;
    var observer = new MutationObserver(function () {
      applyBranding();
    });
    observer.observe(document.body, { childList: true, subtree: true });
  }

  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", init);
  } else {
    init();
  }
})();
