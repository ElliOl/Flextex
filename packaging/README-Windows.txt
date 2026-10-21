FLEXTEX for Windows
===================

Turns a close-up photo of a material into a tileable PBR material for KeyShot.
No installer: flextex.exe is the whole app. Delete it to uninstall.


1. FIRST RUN: "Windows protected your PC"
-----------------------------------------
The exe isn't code-signed (it's an internal build), so Windows SmartScreen will
warn you the first time:

   1. Right-click the downloaded .zip > Properties > tick "Unblock" > OK.
      Do this BEFORE extracting, so the files inside aren't flagged.
   2. Extract the zip and double-click flextex.exe.
   3. If you still see "Windows protected your PC": click "More info",
      then "Run anyway".

On a managed work laptop, IT policy (Defender Application Control, AppLocker
or the antivirus) may block unsigned programs outright, with no "Run anyway"
option. If so, ask IT to allow-list flextex.exe, or get a signed build
(see section 5).


2. REQUIREMENTS
---------------
- Windows 10 or 11, 64-bit (x64). ARM laptops (Snapdragon, Surface) need
  Windows 11: it runs this x64 build through its built-in emulation, a bit
  slower. Windows 10 on ARM can't run it.
- A GPU driver with DirectX 12 or Vulkan. Any normal laptop or desktop has this.
  Over Remote Desktop, or on some virtual machines, the window may fail to
  open. Run it locally instead.
- No other installs needed.


3. USING IT
-----------
1. Drag a photo onto the window (or click "Open photo..."). JPG, PNG or TIFF.
   HEIC (iPhone) photos aren't supported on Windows yet. Convert them to JPG,
   or set the iPhone to Settings > Camera > Formats > "Most Compatible".
   Good photos: shot straight on, in focus, one light from the side, nothing
   else in frame.
2. Answer the three questions: what the material is, where its color comes
   from ("From photo", or "Known color" and type the hex), and how big it is
   (the real width of the crop square, or the size of one grain, in mm).
3. Adjust with the side panel and watch the preview. Hover any control for a
   short explanation.
   - Drag on the preview to move the light. Past the faint ring puts the
     light behind the object.
   - Photo & crop tab: drag the square to move it, drag a corner to
     resize. Keep it on clean material: edges and grooves inside it repeat
     as stripes. The swatch beside the photo shows the result repeated,
     with optional grid lines and 6 x 6 / Fit / 1:1 zoom.
   - "Tiling & crop": Seamless tile, Large (from photo patches: one big
     texture, no repeats), or Procedural (generated from the photo's
     statistics, no seams at any size). Rotation and Straighten line a
     weave or grid up with the square. Export up to 8192 px.
   - "Size" (crop width or grain size) is exported. The Ball / Cube size in
     the tool island only sizes the preview object.
   - Pick a light rig and a floor to check the material in different setups.
   - A red dot on a section title means something in it was changed; the
     arrow after a setting resets it. "Reset" loads the type's defaults.
   - Lacquer / Polish / Glaze are the clear coat under each trade's name.
     Its thickness runs from Thick (a smooth layer over the texture) to
     Thin (the coat follows the texture, so the material looks glossy).
     Once it's thin, its "rougher" balance makes the tops or grooves duller.
   - "Color > Advanced" edits the color map: contrast, hue, levels, color
     ranges, recolor, blur, sharpen. "Before" shows the unadjusted color.
   - Ctrl+Z / Ctrl+Y to undo / redo.
4. Click "Export..." and choose a folder.

MANUAL: open Flextex-Manual.html (next to this file) in any browser. It has
every setting, with screenshots. Keep flextex-demo.mp4 beside it to play the
narrated demo video.

MORE FAITHFUL: MULTI-LIGHT CAPTURE
Shoot 4 photos of the same spot with the phone fixed (tripod or a stack of
books), in a dark room, moving ONE lamp around it: right, bottom, left, top,
at about 45 degrees height. Then use "Multi-light" (or drop all 4
at once). Flextex measures the surface and colour instead of guessing them.
A green "PHOTOMETRIC fit" badge (under ~6%) means a good capture.


4. INTO KEYSHOT
---------------
- Easiest: Library > Materials > Import, then pick
     <name>\<name>_u3m\<name>.u3m
  Keep the .u3m inside its folder (it loads the textures next to it).
- Or File > Import the <name>.glb: a 30 cm plane with the full material
  (coat, transmission, sheen and emission come through glTF).
- Or build it by hand in the Material Graph from the PNGs:
  basecolor, normal_gl (or normal_dx if the bumps look inverted),
  roughness, ao, height (16-bit) and metallic.
- U3M has no emission slot. For glowing materials, use the .glb.


5. FOR WHOEVER MAINTAINS THIS: SIGNING
--------------------------------------
To get rid of the SmartScreen warning, sign the exe with a code-signing
certificate:
- Options: Microsoft "Trusted Signing" (Azure, cheapest, good SmartScreen
  reputation), or an OV/EV certificate from a CA (DigiCert, Sectigo...).
  EV/Trusted Signing get SmartScreen trust immediately; OV builds it up over
  time.
- On Windows:  signtool sign /fd SHA256 /tr http://timestamp.digicert.com /td SHA256 /a flextex.exe
- From a Mac:  osslsigncode sign -pkcs12 cert.pfx -pass ****** -n Flextex -t http://timestamp.digicert.com -in flextex.exe -out flextex-signed.exe
Your company may already have a signing certificate and a process for
internal tools. Check with IT first.

Known gaps in this build: tested on macOS only. The Windows exe is
cross-compiled from a Mac and hasn't been run on a real PC yet, so please
report anything odd. The --cli mode works, but prints nothing to the console
on Windows.
