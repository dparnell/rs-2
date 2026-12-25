// PMHello: a Presentation Manager window in Go. Build it with
//
//	go build -ldflags=-H=rs2pm
//
// PM's calls come from PMWIN.DLL by name. What they are pointed to has to
// lie below 4 GB, where Go's memory is not: it comes from DosAllocMem.
package main

import (
	"os"
	"runtime"
	"syscall"
	"unsafe"
)

var (
	doscalls    = syscall.NewLazyDLL("DOSCALLS")
	dosAllocMem = doscalls.NewProc("#299")

	pmwin              = syscall.NewLazyDLL("PMWIN")
	winInitialize      = pmwin.NewProc("WinInitialize")
	winCreateMsgQueue  = pmwin.NewProc("WinCreateMsgQueue")
	winRegisterClass   = pmwin.NewProc("WinRegisterClass")
	winCreateStdWindow = pmwin.NewProc("WinCreateStdWindow")
	winGetMsg          = pmwin.NewProc("WinGetMsg")
	winDispatchMsg     = pmwin.NewProc("WinDispatchMsg")
	winDefWindowProc   = pmwin.NewProc("WinDefWindowProc")
	winDestroyWindow   = pmwin.NewProc("WinDestroyWindow")
	winDestroyMsgQueue = pmwin.NewProc("WinDestroyMsgQueue")
	winTerminate       = pmwin.NewProc("WinTerminate")
	winBeginPaint      = pmwin.NewProc("WinBeginPaint")
	winEndPaint        = pmwin.NewProc("WinEndPaint")
	winQueryWindowRect = pmwin.NewProc("WinQueryWindowRect")
	winDrawText        = pmwin.NewProc("WinDrawText")
	winPostMsg         = pmwin.NewProc("WinPostMsg")
)

const (
	hwndDesktop = 1
	wmPaint     = 0x23
	wmQuit      = 0x2a

	csSizeRedraw = 0x4
	wsVisible    = 0x80000000
	// title bar, system menu, sizing border, minimize and maximize
	// buttons, PM chooses the place, in the window list
	fcf = 0x1 | 0x2 | 0x8 | 0x30 | 0x400 | 0x800

	clrBlack, clrWhite                       = ^uintptr(0), ^uintptr(1)
	dtCenter, dtVCenter, dtEraseRect uintptr = 0x100, 0x400, 0x8000
)

// low is a page below 4 GB, for what PM reads and writes.
var low uintptr

func page() []byte {
	return unsafe.Slice((*byte)(*(*unsafe.Pointer)(unsafe.Pointer(&low))), 4096)
}

// text puts a string for PM at an offset of the page.
func text(at int, s string) uintptr {
	page()[at+copy(page()[at:], s)] = 0
	return low + uintptr(at)
}

func call(p *syscall.LazyProc, a ...uintptr) uintptr {
	r, _ := p.Call(a...)
	return uintptr(uint32(r)) // handles, BOOLs and the like have 32 bits
}

// window is the window procedure.
func window(hwnd, msg, mp1, mp2 uintptr) uintptr {
	switch uint32(msg) {
	case wmPaint:
		hps := call(winBeginPaint, hwnd, 0, 0)
		call(winQueryWindowRect, hwnd, low+512)
		s := "Hello from Go and Presentation Manager!"
		call(winDrawText, hps, uintptr(len(s)), text(256, s), low+512, clrBlack, clrWhite, dtCenter|dtVCenter|dtEraseRect)
		call(winEndPaint, hps)
		if len(os.Args) > 1 { // (a test: it ends once it is painted)
			call(winPostMsg, hwnd, wmQuit, 0, 0)
		}
		return 0
	}
	r, _ := winDefWindowProc.Call(hwnd, msg, mp1, mp2)
	return r
}

func main() {
	// A message queue belongs to its thread.
	runtime.LockOSThread()
	if rc := call(dosAllocMem, uintptr(unsafe.Pointer(&low)), 4096, 0x13); rc != 0 {
		os.Exit(int(rc))
	}
	hab := call(winInitialize, 0)
	hmq := call(winCreateMsgQueue, hab, 0)
	class := text(0, "GoHello")
	call(winRegisterClass, hab, class, syscall.NewCallback(window), csSizeRedraw, 0)
	*(*uint32)(unsafe.Pointer(&page()[1024])) = fcf
	frame := call(winCreateStdWindow, hwndDesktop, wsVisible, low+1024, class, text(64, "Hello"), 0, 0, 0, low+1028)
	if frame == 0 {
		os.Exit(1)
	}
	qmsg := low + 2048
	for call(winGetMsg, hab, qmsg, 0, 0, 0) != 0 {
		call(winDispatchMsg, hab, qmsg)
	}
	call(winDestroyWindow, frame)
	call(winDestroyMsgQueue, hmq)
	call(winTerminate, hab)
}
