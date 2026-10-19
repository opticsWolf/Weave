xattr 0.2.3 (MIT/Apache-2.0), vendored unchanged except for one line: it
names `libc::ENOATTR`, which current libc no longer exports on Linux
(`ENOATTR == ENODATA` there). Pulled in by gpui_http_client -> zed-async-tar;
remove this patch once gpui depends on a fixed xattr.
