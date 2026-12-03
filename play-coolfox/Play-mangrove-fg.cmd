@echo off
rem Frame generation on from the start (DLSS FG 2x; run Get-DLSS.cmd once first). Same as Play-mangrove.cmd with the argument fg on Series S. Use the Mangrove window for Series X frame generation.
call "%~dp0Play-mangrove.cmd" %* fg
