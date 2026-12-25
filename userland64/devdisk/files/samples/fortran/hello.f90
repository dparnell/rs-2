! Fortran on rs2:  flang -O2 hello.f90 -o HELLO.EXE
module shapes
  implicit none
  type, abstract :: shape
  contains
    procedure(area_of), deferred :: area
  end type
  abstract interface
    pure real(8) function area_of(this)
      import shape
      class(shape), intent(in) :: this
    end function
  end interface
  type, extends(shape) :: circle
    real(8) :: r
  contains
    procedure :: area => circle_area
  end type
contains
  pure real(8) function circle_area(this)
    class(circle), intent(in) :: this
    circle_area = acos(-1d0) * this%r**2
  end function
end module

module os2
  ! The OS/2 kernel: a DLL's function by its name or its number.
  use iso_c_binding
  implicit none
  interface
    integer(c_int) function DosQuerySysInfo(first, last, buf, size) bind(C, name="DOSCALLS.348")
      import c_int
      integer(c_int), value :: first, last, size
      integer(c_int) :: buf(*)
    end function
  end interface
end module

program hello
  use shapes
  use os2
  use iso_fortran_env, only: compiler_version
  implicit none
  class(shape), allocatable :: s
  integer(c_int) :: info(2), rc
  real(8) :: a(3, 3), b(3)
  complex(8) :: z
  integer :: i, u
  character(80) :: line

  print '(a)', 'Hello from Fortran: ' // compiler_version()
  rc = DosQuerySysInfo(11, 12, info, 8)
  print '(a,i0,a,i0)', 'OS/2 ', info(1), '.', info(2)
  print '(a,i0)', 'Sum 1..100 = ', sum([(i, i = 1, 100)])
  allocate (s, source=circle(2d0))
  print '(a,f8.4)', 'Area', s%area()

  a = reshape([2, 1, 0, 1, 3, 1, 0, 1, 4], [3, 3])
  b = matmul(a, [1d0, 2d0, 3d0])
  print '(a,3f7.2)', 'A x =', b
  z = exp((0d0, 1d0) * acos(-1d0))
  print '(a,f6.3,sp,f6.3,a)', 'e^(i pi) =', z, 'i'

  open (newunit=u, file='hello.tmp', status='replace')
  write (u, '(a,i5)') 'line', (i, i = 1, 1)
  rewind (u)
  read (u, '(a)') line
  close (u, status='delete')
  print '(2a)', 'Read back: ', trim(line)
  do i = 1, command_argument_count()
    call get_command_argument(i, line)
    print '(a,i0,2a)', 'Argument ', i, ': ', trim(line)
  end do
end program
