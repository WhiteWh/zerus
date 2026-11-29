#!/usr/bin/env python3
"""Run the real Activity attachment row against a synthetic PNG in private WebKit."""
import argparse
import base64
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys

PNG = base64.b64decode("iVBORw0KGgoAAAANSUhEUgAAAKAAAABkAQAAAAApzQYiAAAAHklEQVR4nGNYhQUwjAqOCo4KjgqOCo4KjgqOCqICAKqsMGxddEMEAAAAAElFTkSuQmCC")


def worker(args):
    for key, name in (("HOME", "home"), ("XDG_CONFIG_HOME", "config"), ("XDG_DATA_HOME", "data"), ("XDG_CACHE_HOME", "cache")):
        path = args.output / name
        path.mkdir()
        os.environ[key] = str(path)
    os.environ["GSETTINGS_BACKEND"] = "memory"
    os.environ["NO_AT_BRIDGE"] = "1"
    import gi
    gi.require_version("Gtk", "3.0")
    gi.require_version("WebKit2", "4.1")
    gi.require_version("Soup", "3.0")
    from gi.repository import Gio, GLib, Gtk, Soup, WebKit2
    Gtk.init_check()
    context = WebKit2.WebContext.new_ephemeral()
    requests = []
    responses = []

    def image(request, _data=None):
        requests.append(request.get_uri())
        try:
            stream = Gio.MemoryInputStream.new_from_bytes(GLib.Bytes.new(PNG))
            response = WebKit2.URISchemeResponse.new(stream, len(PNG))
            response.set_content_type("image/png")
            headers = Soup.MessageHeaders.new(Soup.MessageHeadersType.RESPONSE)
            headers.append("Cache-Control", "no-store")
            headers.append("X-Content-Type-Options", "nosniff")
            headers.append("Cross-Origin-Resource-Policy", "cross-origin")
            response.set_http_headers(headers)
            responses.append((response, stream))
            request.finish_with_response(response)
        except Exception as error:
            print(f"synthetic image response failed: {error}", file=sys.stderr, flush=True)

    context.register_uri_scheme("zerus-file", image)
    manager = WebKit2.UserContentManager()
    manager.register_script_message_handler("result")
    view = WebKit2.WebView(user_content_manager=manager, web_context=context)
    window = Gtk.Window(title="Zerus Activity image regression (synthetic)")
    window.set_default_size(1000, 800)
    window.add(view)
    result = {"failures": ["No Activity result received"]}

    def received(_manager, value):
        nonlocal result
        result = json.loads(value.get_js_value().to_string())
        result["requests"] = requests
        window.destroy()
        Gtk.main_quit()

    def deadline():
        window.destroy()
        Gtk.main_quit()
        return False

    manager.connect("script-message-received::result", received)
    window.connect("delete-event", lambda *_: Gtk.main_quit())
    GLib.timeout_add_seconds(30, deadline)
    view.load_uri(args.url)
    window.show_all()
    Gtk.main()
    result["requests"] = requests
    args.output.joinpath("result.json").write_text(json.dumps(result, indent=2) + "\n", encoding="utf-8")
    print(json.dumps(result), flush=True)
    return 1 if result.get("failures") else 0


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--url", required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--worker", action="store_true", help=argparse.SUPPRESS)
    args = parser.parse_args()
    if not args.url.startswith("http://127.0.0.1:"):
        parser.error("use the local Vite server")
    args.output = args.output.resolve()
    if args.worker:
        return worker(args)
    args.output.mkdir(mode=0o700, parents=True, exist_ok=False)
    for tool in ("dbus-run-session", "xvfb-run"):
        assert shutil.which(tool), f"missing prerequisite: {tool}"
    command = ["dbus-run-session", "--", "xvfb-run", "-a", "-s", "-screen 0 1440x900x24",
               sys.executable, str(Path(__file__).resolve()), "--worker", "--url", args.url, "--output", str(args.output)]
    return subprocess.run(command, timeout=60).returncode


if __name__ == "__main__":
    raise SystemExit(main())
