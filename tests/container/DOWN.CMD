/* Shut the system down (keep.sh) */
call RxFuncAdd 'SysShutDownSystem', 'RexxUtil', 'SysShutDownSystem'
say 'down' SysShutDownSystem()
say '== done'
