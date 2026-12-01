@echo off
rem Ray tracing on (BVH builder + reflections). s unless you pass x.
if "%~1"=="" (call "%~dp0Play-mangrove.cmd" s rt) else (call "%~dp0Play-mangrove.cmd" %1 rt)
