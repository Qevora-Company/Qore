# Download page

https://qore-download.boykamel8989.workers.dev, written in Qore (`main.qore`). Cloudflare
cannot run Qore programs, so Qore writes the page and Cloudflare serves it with the files.

The front page forwards to https://qore.boykamel8989.workers.dev/download (`public/_redirects`),
which links to the files here. It shows their sizes and checksums, so update it with every release.

For a new release, with its files and `SHA256SUMS.txt` in `<release>`:

```sh
qore build main.qore -o write-page
VERSION=1.1.0 ./write-page build <release>
python3 gather.py <release> site
npx wrangler deploy
```

To see it while you change it: `RELEASE=<release> qore run main.qore`.
