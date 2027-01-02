# Webcams

rs2 shows and photographs with USB webcams of the USB Video Class (UVC), which
nearly all webcams are, those built into laptops included. OS/2 had no driver for
them.

Status (2027-01-02): works in QEMU with a webcam of our own
([Testing](#testing)). **No real camera was tried yet.**

| Part | Where |
|------|-------|
| Streaming endpoints in the xHCI driver | `kernel/src/drivers/xhci.rs`, DDK 2.7 ([MODULES.md](MODULES.md#streams)) |
| The driver, `USBCAM.KMD` | `modules/usbcam` |
| Descriptors, negotiation, payloads, pixel formats, the device's interface | `crates/camera` (host-tested) |
| The Camera program, `\OS2\APPS\CAMERA.EXE` | `userland/camera` |
| A webcam for QEMU | `tools/fakecam` |

## The Camera program

"Camera" (`<RS2_CAMERA>`) in Programs > Utilities shows the picture. Space or the
round button saves it as `PICnnnnn.JPG` in `\PICTURES` of the start-up drive, or in
another folder; Ctrl+Insert copies it. The Camera menu has the camera and picture
size, the camera's own settings (brightness, exposure, ...) and a mirror image. A
camera can be connected and disconnected while the window is open. What was
chosen is kept in OS2.INI (application `CAMERA`).

`CAMERA /SNAP file` takes one photograph without a window, for scripts; it ends
with 1 if it could not.

Motion JPEG pictures are saved as the camera sent them, with the Huffman tables put
in that most cameras leave out. Others are made into JPEG files.

## The driver

`USBCAM.KMD` takes devices with a video streaming interface whose formats it
knows: Motion JPEG, YUY2, UYVY, NV12, I420 and 8-bit grey (infrared cameras).
H.264 and the other compressed formats are left out of the list, and so are still
image capture, the cameras' buttons and their microphones.

- Class versions 1.0, 1.1 and 1.5; isochronous and bulk cameras.
- The configuration descriptor is read again in `attach`: a camera with many sizes
  has one longer than the 2 KB the xHCI driver reads.
- The smallest alternate setting that carries the payload size the camera asks for
  is used. If the bus has no room for it, the camera is reported as busy.
- A bulk camera in its interface's only setting gets no SET_INTERFACE before it
  streams, and a cleared halt when it stops, as from Windows and Linux.
- A picture with a packet missing is dropped if that can be seen: by an error
  from the controller or the camera, or by its size. A Motion JPEG picture that lost
  a packet without an error can be shown damaged.
- A device has one stream at a time, so of two cameras in one housing (a picture
  and an infrared one) one can be on.

It works in a process of its own too (`KMOD LOAD /P`,
[DRIVER-PROCESSES.md](DRIVER-PROCESSES.md)).

## `\DEV\CAMERA$`

Programs open the device and use DosDevIOCtl, category 0x91. Parameters and data
are 32-bit words; `crates/camera/src/device.rs` has them exactly. Pass null
pointers with a length of 0 where there are no parameters or no data.

| Function | Parameters | Data returned |
|----------|------------|---------------|
| 0x60 COUNT | | cameras, a number that changes with them |
| 0x61 INFO | index | number, vendor and product, viewers, modes, name |
| 0x62 MODE | camera, index | format (FOURCC), width, height, intervals |
| 0x63 START | camera, format, width, height, interval | viewer, the mode it runs in |
| 0x64 STOP | viewer | |
| 0x65 WAIT | viewer, last number seen, milliseconds | number, size, time, damaged |
| 0x66 READ | viewer, number, offset | the picture's bytes from there |
| 0x67 GET_CONTROL | camera, control | least, most, step, default, value |
| 0x68 SET_CONTROL | camera, control, value | |

Several programs can watch one camera; the first one's mode counts. A viewer that
has not asked for 3 seconds is forgotten, so a program that ended does not
leave the camera on. An IOCtl moves up to 1 MB: read larger pictures in pieces.

Errors: 20 the camera or the viewer is gone, 31 the camera did not answer as it
should, 33 the picture is gone already (wait for the next), 50 no such control, 87
wrong parameters, 121 no picture in time, 170 busy, 259 no more.

## Testing

QEMU has no webcam, but it can pass a USB device of the host through, with libusb.
`tools/fakecam` is a library with libusb's interface and one device behind it, a
camera that shows colour bars, a moving line and its pictures' numbers:

```
cargo xtask run --usb-camera                 # isochronous, USB 2
cargo xtask run --usb-camera=bulk,notables   # bulk, JPEG without Huffman tables
cargo xtask run --usb-camera=super,uvc15,two # USB 3, class version 1.5, two cameras
cargo xtask run --usb-camera=loss            # every 2000th packet is missing
```

`device_del camera` in QEMU's monitor unplugs it, `device_add
usb-host,bus=xhci.0,hostbus=1,hostaddr=1,id=camera` plugs it in again. Written for
macOS and Linux, tried on macOS.

`CAMERA /SELFTEST` starts every mode of every camera for two seconds and checks the
interface, the controls and, with this camera, what each picture shows.

QEMU does not keep up with isochronous transfers that are full all the time:
uncompressed pictures come at 2 to 28 a second instead of 30 there, with the
driver waiting for packets most of the time. Motion JPEG and bulk cameras
reach their full rate. So the isochronous driver's own limit is not known.

Also tried: the driver unloaded and loaded again four times while it streamed, its
process ended ten times while it streamed (`APITEST DRVEND path 10 3500`), the camera
unplugged and plugged in again, and a hub, keyboard, tablet, network adapter and USB
disk beside it. The picture came back each time.

Web pages in the Web Browser (WEB64) can use cameras, after asking: see
[SERVO.md](SERVO.md#cameras). `tests/camera` has pages to test it with.

Windows programs, 32- and 64-bit, use the cameras through AVICAP32 and DirectShow
([docs/WIN32.md](WIN32.md), "Webcams"); `RS2\CAP32.EXE -test` and `CAP64.EXE` check that:

```
cargo xtask run --headless --usb-camera=bulk --timeout 60 --init "RS2\CAP32.EXE -test"
```

Not done: recording video, OS/2 multimedia, WebRS2 and Ombrine.
