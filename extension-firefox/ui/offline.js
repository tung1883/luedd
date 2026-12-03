const ext = globalThis.browser?.runtime ? globalThis.browser : globalThis.chrome;
const status = document.getElementById("status");

async function check(manual) {
  if (manual) status.textContent = "Checking\u2026";
  let reply = null;
  try {
    reply = await ext.runtime.sendMessage({ type: "stat" });
  } catch {
    reply = null;
  }
  if (reply?.connected || reply?.list?.length) location.replace("popup.html");
  else if (manual) status.textContent = "Still not reachable.";
}

document.getElementById("retry").addEventListener("click", () => check(true));
check(false);
setInterval(() => check(false), 3000);
