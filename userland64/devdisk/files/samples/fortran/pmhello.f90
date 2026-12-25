! A Presentation Manager program in Fortran:
!     flang -O2 pmhello.f90 -o PMHELLO.EXE
! PMHELLO /T closes its window after a second.
module pm
  use iso_c_binding
  implicit none
  ! The program's type, which rs2 reads from its file: 3 is a PM program.
  integer(c_int), bind(C, name="RS2_APPTYPE") :: apptype = 3

  integer(c_int), parameter :: WM_PAINT = int(z'23'), WM_TIMER = int(z'24'), WM_CLOSE = int(z'29')
  integer(c_int), parameter :: CLR_WHITE = -2, CLR_DARKBLUE = 9
  integer(c_int), parameter :: DT_CENTER = int(z'100'), DT_VCENTER = int(z'400')
  integer(c_int), parameter :: CS_SIZEREDRAW = 4, HWND_DESKTOP = 1

  type, bind(C) :: rectl
    integer(c_int) :: left, bottom, right, top
  end type
  type, bind(C) :: qmsg
    integer(c_int) :: hwnd, msg
    type(c_ptr) :: mp1, mp2
    integer(c_int) :: time, x, y, reserved
  end type

  interface
    integer(c_int) function WinInitialize(options) bind(C, name="PMWIN.WinInitialize")
      import; integer(c_int), value :: options
    end function
    integer(c_int) function WinCreateMsgQueue(hab, n) bind(C, name="PMWIN.WinCreateMsgQueue")
      import; integer(c_int), value :: hab, n
    end function
    integer(c_int) function WinRegisterClass(hab, name, proc, style, extra) bind(C, name="PMWIN.WinRegisterClass")
      import; integer(c_int), value :: hab, style, extra
      character(c_char) :: name(*)
      type(c_funptr), value :: proc
    end function
    integer(c_int) function WinCreateStdWindow(parent, style, flags, class, title, cstyle, hmod, id, client) &
        bind(C, name="PMWIN.WinCreateStdWindow")
      import; integer(c_int), value :: parent, style, cstyle, hmod, id
      integer(c_int) :: flags, client
      character(c_char) :: class(*), title(*)
    end function
    integer(c_int) function WinGetMsg(hab, msg, hwnd, first, last) bind(C, name="PMWIN.WinGetMsg")
      import; integer(c_int), value :: hab, hwnd, first, last
      type(qmsg) :: msg
    end function
    type(c_ptr) function WinDispatchMsg(hab, msg) bind(C, name="PMWIN.WinDispatchMsg")
      import; integer(c_int), value :: hab
      type(qmsg) :: msg
    end function
    type(c_ptr) function WinDefWindowProc(hwnd, msg, mp1, mp2) bind(C, name="PMWIN.WinDefWindowProc")
      import; integer(c_int), value :: hwnd, msg
      type(c_ptr), value :: mp1, mp2
    end function
    integer(c_int) function WinPostMsg(hwnd, msg, mp1, mp2) bind(C, name="PMWIN.WinPostMsg")
      import; integer(c_int), value :: hwnd, msg
      type(c_ptr), value :: mp1, mp2
    end function
    integer(c_int) function WinBeginPaint(hwnd, hps, rect) bind(C, name="PMWIN.WinBeginPaint")
      import; integer(c_int), value :: hwnd, hps
      type(rectl) :: rect
    end function
    integer(c_int) function WinEndPaint(hps) bind(C, name="PMWIN.WinEndPaint")
      import; integer(c_int), value :: hps
    end function
    integer(c_int) function WinQueryWindowRect(hwnd, rect) bind(C, name="PMWIN.WinQueryWindowRect")
      import; integer(c_int), value :: hwnd
      type(rectl) :: rect
    end function
    integer(c_int) function WinFillRect(hps, rect, color) bind(C, name="PMWIN.WinFillRect")
      import; integer(c_int), value :: hps, color
      type(rectl) :: rect
    end function
    integer(c_int) function WinDrawText(hps, n, text, rect, fore, back, flags) bind(C, name="PMWIN.WinDrawText")
      import; integer(c_int), value :: hps, n, fore, back, flags
      character(c_char) :: text(*)
      type(rectl) :: rect
    end function
    integer(c_int) function WinStartTimer(hab, hwnd, id, ms) bind(C, name="PMWIN.WinStartTimer")
      import; integer(c_int), value :: hab, hwnd, id, ms
    end function
    integer(c_int) function WinDestroyWindow(hwnd) bind(C, name="PMWIN.WinDestroyWindow")
      import; integer(c_int), value :: hwnd
    end function
    integer(c_int) function WinDestroyMsgQueue(hmq) bind(C, name="PMWIN.WinDestroyMsgQueue")
      import; integer(c_int), value :: hmq
    end function
    integer(c_int) function WinTerminate(hab) bind(C, name="PMWIN.WinTerminate")
      import; integer(c_int), value :: hab
    end function
  end interface
contains
  recursive function window_proc(hwnd, msg, mp1, mp2) result(res) bind(C)
    integer(c_int), value :: hwnd, msg
    type(c_ptr), value :: mp1, mp2
    type(c_ptr) :: res
    character(*), parameter :: text = 'Hello from Fortran and Presentation Manager'
    type(rectl) :: r
    integer(c_int) :: hps, ok
    res = c_null_ptr
    select case (msg)
    case (WM_PAINT)
      hps = WinBeginPaint(hwnd, 0, r)
      ok = WinQueryWindowRect(hwnd, r)
      ok = WinFillRect(hps, r, CLR_WHITE)
      ok = WinDrawText(hps, len(text), text, r, CLR_DARKBLUE, CLR_WHITE, ior(DT_CENTER, DT_VCENTER))
      ok = WinEndPaint(hps)
    case (WM_TIMER)
      ok = WinPostMsg(hwnd, WM_CLOSE, c_null_ptr, c_null_ptr)
    case default
      res = WinDefWindowProc(hwnd, msg, mp1, mp2)
    end select
  end function
end module

program pmhello
  use pm
  implicit none
  character(*), parameter :: class = 'FortranHello' // c_null_char
  integer(c_int) :: hab, hmq, frame, client, flags, ok
  type(qmsg) :: msg
  type(c_ptr) :: res
  character(8) :: arg

  hab = WinInitialize(0)
  hmq = WinCreateMsgQueue(hab, 0)
  ok = WinRegisterClass(hab, class, c_funloc(window_proc), CS_SIZEREDRAW, 0)
  flags = int(z'C3B')     ! title bar, system menu, sizing border, buttons, task list, shell position
  client = 0
  frame = WinCreateStdWindow(HWND_DESKTOP, int(z'80000000', c_int), flags, class, 'Fortran' // c_null_char, 0, 0, 1, client)
  if (frame == 0) error stop 1
  call get_command_argument(1, arg)
  if (arg == '/T' .or. arg == '/t') ok = WinStartTimer(hab, client, 1, 1000)
  do while (WinGetMsg(hab, msg, 0, 0, 0) /= 0)
    res = WinDispatchMsg(hab, msg)
  end do
  ok = WinDestroyWindow(frame)
  ok = WinDestroyMsgQueue(hmq)
  ok = WinTerminate(hab)
end program
