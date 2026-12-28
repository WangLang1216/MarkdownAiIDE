; 安装完成后的图标处理：
; 1. 把 .md / .markdown 的 DefaultIcon 从应用 exe 图标换成默认的「折角文稿」，
;    这样装完立刻就是文稿图标，而不是软件图标；应用启动后还会按设置里保存的款式再校准。
; 2. 通知资源管理器立即刷新图标缓存。
!macro NSIS_HOOK_POSTINSTALL
  WriteRegStr HKCU "Software\Classes\MarkdownAiIDE.markdown\DefaultIcon" "" "$\"$INSTDIR\icons\md-icons\page-markdown.ico$\",0"
  System::Call "shell32::SHChangeNotify(i,i,i,i) (0x08000000, 0x1000, 0, 0)"
!macroend
