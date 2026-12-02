@echo off
rem Frame generation on from the start (DLSS FG 2x; run Get-DLSS.cmd once first). Series S unless you pass x. Same as Play-mangrove.cmd with the argument fg.
call "%~dp0Play-mangrove.cmd" %* fg
