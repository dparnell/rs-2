.* CAMERA.HLP: help for rs2's Camera (userland/camera,
.* OS2\APPS\CAMERA.EXE). The res= numbers are main.rs's PANEL_*. xtask
.* compiles this file with crates/ipf into OS2\HELP\CAMERA.HLP.
:userdoc.
:title.Camera Help
.*
:h1 res=1 id=general.Camera
:i1.Camera
:p.Camera shows the picture of a webcam and takes photographs with it. The
camera can be connected by USB at any time, also while this window is open&semi.
the camera built into a portable computer is usually a USB camera too.
:p.Press the space bar or click the round button to
:link reftype=hd res=3.take a picture:elink..
:p.The line at the bottom has the camera's name, the size of the picture and
how many pictures the camera sends in a second. In poor light many cameras
send fewer.
:p.See also&colon.
:ul compact.
:li.:link reftype=hd res=4.Camera and picture size:elink.
:li.:link reftype=hd res=5.Camera settings:elink.
:li.:link reftype=hd res=6.The folder for pictures:elink.
:li.:link reftype=hd res=7.When there is no picture:elink.
:eul.
.*
:h2 res=2 id=keys.Keys
:i1.keys
:dl tsize=20 break=none.
:dt.Space
:dd.take a picture
:dt.Ctrl+Insert
:dd.copy the picture to the clipboard
:dt.F3
:dd.end the program
:dt.F1
:dd.help
:edl.
.*
:h2 res=3 id=take.Taking a picture
:i1.photographs
:p.:hp2.Take a picture:ehp2. saves what the camera shows as a file,
PIC00001.JPG, PIC00002.JPG and so on, in the
:link reftype=hd res=6.folder for pictures:elink.. The line at the bottom
says which.
:p.:hp2.Copy:ehp2. puts the picture on the clipboard, for other programs.
:p.:hp2.Mirror image:ehp2. swaps left and right in the window, as a mirror
does. Files are saved as the camera sees them, a copy as it is shown.
.*
:h2 res=4 id=choose.Camera and picture size
:i1.picture size
:p.Choose the camera, if there are several, and the size of its pictures. The
list has the sizes the camera offers, each with the most pictures in a second
it sends in that size.
:p.Large sizes usually come as Motion JPEG, which the processor has to
decode. If the picture is not smooth, choose a smaller size.
:p.If another program shows the same camera already, both see it in the size
that program chose.
.*
:h2 res=5 id=settings.Camera settings
:i1.brightness
:i1.exposure
:p.These are the settings the camera itself has, so the list differs from
camera to camera. They work at once.
:p.While an automatic setting is on, the camera chooses the value it stands
for, and that one cannot be changed by hand.
:p.:hp2.Against flicker:ehp2. is the frequency of the electric light&colon. 50
Hz in Europe and most of the world, 60 Hz in North America. Choose it if
bands of light and dark move through the picture.
:p.:hp2.Defaults:ehp2. sets everything as it was when the camera was made.
.*
:h2 res=6 id=folder.The folder for pictures
:i1.folder
:p.Pictures are saved in the folder PICTURES on the drive the system starts
from, unless you type another one here. It is made when the first picture is
taken.
:p.:hp2.Open the folder:ehp2. shows it on the desktop.
.*
:h2 res=7 id=nothing.When there is no picture
:i1.problems
:p.:hp2.There is no camera&colon.:ehp2. No USB camera of the video class is
connected. Nearly all webcams are of that class. Some portable computers have
a key or a slide that disconnects the camera.
:p.:hp2.The driver is not loaded&colon.:ehp2. USBCAM.KMD is missing in
\RS2\BOOT\MODULES, or was unloaded (KMOD at a command prompt).
:p.:hp2.The camera cannot start&colon.:ehp2. Cameras for pictures and for
recognizing faces are often in one housing, and only one of them can be on.
Several cameras on one USB hub can need more than the connection carries&colon.
choose a smaller size, or connect one of them elsewhere.
:euserdoc.
