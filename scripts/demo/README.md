# The demo video

`docs/demo.webp` at the top of the README, and `docs/demo.mp4`, the same in
full size, are made by what is in this folder. Nothing in the video is
drawn by hand: the pictures of the program are of the real program,
searching a home folder that is made for the purpose, and the times it
shows are the times it took. The one exception is the pointer that drags
files out of the window, and the line it carries: on a screen that
nobody sits at there is no pointer to photograph. The drag itself is
real; the files arrive in the folder of the file manager beside the
window, which is photographed before and after.

## To make it again

1. **A home folder to search.** A few dozen documents written for the video
   (budgets, a project, a journey, a scanned letter, a photographed
   receipt) among forty thousand files of the kind a home folder fills up
   with.

   ```sh
   python3 scripts/demo/make_corpus.py /home/demo
   ```

   Needs `python-docx`, `python-pptx`, `openpyxl`, `reportlab` and `Pillow`,
   and LibreOffice for the older and the OpenDocument formats.

2. **The pictures on Linux.** The program runs on a screen of its own
   (Xvfb), is typed into, and photographed after every key. At the end
   three results are dragged into a folder of PCManFM, a file manager,
   beside the window.

   ```sh
   cargo build --release -p anything -p anything-cli
   scripts/demo/linux-shots.sh target/release /home/demo pictures/linux
   ```

   Needs `Xvfb`, Openbox, `xdotool`, ImageMagick, Tesseract and PCManFM.
   The time of the first search is said again in the line below the
   picture (`FIRST_SEARCH` in `video/video.html`): it has to be the time
   that the picture `budget-6` shows, at the bottom left of the window.

3. **The pictures on a Mac.** `scripts/demo/mac-shots.sh` does the same on
   a Mac. The CI workflow runs it on GitHub's Macs when it is started by
   hand with **demo** ticked (Actions → CI → Run workflow); the pictures are
   then in the folder `demo` of the artifact `mac-macos-15-intel`, to be
   unpacked into `pictures/mac`. With them are `window.txt` and `dock.txt`,
   where the window and the icon in the Dock were, by which the video
   knows where to look. (The artifact `mac-macos-latest` has the same from
   a Mac with Apple's processor, whose screen on GitHub is a small one.)

4. **The video.** `video/video.html` is the video as a page: where
   everything is at which moment. `video/render.js` opens it in a browser,
   photographs it thirty times for every second and keeps the pictures in
   a master that loses nothing. From that, `ffmpeg` makes the video and
   `video/webp.py` the moving picture.

   ```sh
   node scripts/demo/video/render.js --linux pictures/linux --mac pictures/mac --out docs
   ```

   Needs Node with Playwright and its Chromium, the fonts Inter and Inter
   Display, `ffmpeg` with libx264, and Python with Pillow. With
   `--at 12.5,30` it writes pictures of those seconds instead, for looking
   at a change; with `--master film.mkv` it keeps the master, and uses one
   that is there, for trying other settings without photographing again
   (`--crf`, `--webpwidth`, `--webpquality`, `--webpfps`).

What the video says and when is at the top of the script in
`video/video.html`: the times of the scenes (`S`), what is typed (`reel`),
where the camera looks (`camera`), the line below (`captions`), the
frames around things (`marks`) and the keys that are pressed
(`presses`). The icon in it is read from `assets/logo.svg`.

## What it does and does not do

The video shows the program, goes closer to what is happening in it, and
says in one plain line what that is. Everything else was taken out, and
should stay out:

- The camera moves only to follow something: the list as it is typed
  into, the time, the page, the menu, the folder. It does not sway, tilt
  or fly in.
- No light behind the pictures, no flashes or lines rushing past at a
  change of scene, no letters that bounce in. A scene begins with a fade.
- No colours the program does not have: a plain dark background, and
  frames in the yellow the program marks matches with, without a glow.
- No badges ("new in 0.4"), labels on the frames, logo in the corner or
  numbers in bubbles: the time is shown where the program shows it.
- One literal sentence per scene, about what the person sees and can do;
  not a slogan, and not how the program or the video was made.
- A key is drawn only while it is pressed, as nothing else shows it.
