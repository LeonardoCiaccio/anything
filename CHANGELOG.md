# What changed

## 0.2.1

- **Excluded words on the command line.** A search given to `anything-cli`
  as one quoted argument found nothing when it had an excluded word in it:
  `anything-cli search -- "report -draft"` was taken as the phrase
  "report draft" instead of "report" without "draft". An argument with an
  excluded word (`-draft` or `!draft`) is now searched for as it is typed
  in the window; arguments of plain words are a phrase as before. Searches
  typed in the window, and words given as separate arguments, were not
  affected.

## 0.2.0

- **Always at hand.** Anything can stay in the background with an icon in
  the notification area, and a shortcut — `Alt+Shift+Space` unless you
  choose another — shows and hides the window from anywhere. It can start
  when you sign in, and a second start brings up the window that is already
  there.
- **Scanned documents and pictures.** Scanned PDFs, faxes, photographed
  letters and screenshots are read by text recognition in the background:
  with what Windows has built in, and with Tesseract on Linux.
- **The page itself.** A PDF, a scan or a picture is shown as it looks, with
  every match marked where it is written, and `Enter` opens the document at
  that page.
- **Misspelt words.** When nothing is found, similar words are tried:
  `recieve` finds `receive`, and the window says so.
- **Whole drives in seconds on Windows.** As an option, the list of an NTFS
  drive is taken from the drive's own file table instead of from every
  folder in turn.
- **New versions.** Anything asks once a day which version is the newest and
  says when there is one. Where it was installed by its setup program
  (Windows) or its `install.sh` (Linux) and the release is signed, one click
  installs the new version and starts it. It can be switched off under
  Settings → General.
- **Signed releases.** The release workflow signs the Windows programs and
  the installer when a certificate is configured, and signs the description
  of each release that the installed programs read.

## 0.1.0

The first version: file names and the text inside files in one search box;
PDF, Word, Excel, PowerPoint, OpenDocument, RTF, e-books, web pages and
plain text; phrases, wildcards, regular expressions and filters; an index
that follows changes on disk; a window and a command line tool, for Linux
and Windows.
