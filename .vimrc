"-- syntax highlighting --"
syntax on
filetype on
filetype plugin on
filetype indent on
set nocompatible

"-- enforce fileformat and unicode --"
set fileformat=unix
set encoding=UTF-8

"-- tab formatting --"
set shiftwidth=4
set tabstop=4
set softtabstop=4
set autoindent
set smartindent
set smarttab
set expandtab

"-- no wrapping --"
set nowrap

"-- cursor highlights --"
set cursorline
set number 
set scrolloff=8
set signcolumn=yes

"-- swap/buffer/clipboard/errorbell --"
set noerrorbells visualbell t_vb=
set noswapfile
set nobackup
set undodir=~/.vim/undodir
set undofile
set clipboard=unnamed

"-- search options --"
set ignorecase
set smartcase
set incsearch
set hlsearch
nnoremap <CR> :noh<CR><CR>:<backspace>

"-- plugins --"
so ~/.vim/plugins.vim
so ~/.vim/plugin-config.vim
" so ~/.vim/autoclose.vim
so ~/.vim/remap.vim

"-- line numbers grey --"
highlight LineNr term=bold cterm=NONE ctermfg=DarkGrey ctermbg=NONE

"-- match pairs of things --"
set matchpairs+=<:> " use % to jump between pairs
runtime! macros/matchit.vim

"-- line width --"
set textwidth=79

"-- mouse --"
set mouse=a

"-- colors --"
set termguicolors
set noshowmode
set showcmd
set laststatus=2
set background=dark
colorscheme dawnblush
let g:python_highlight_all = 1
" hi SignColumn guibg=NONE ctermbg=NONE
" hi Normal guibg=NONE ctermbg=NONE
" hi clear CursorLine
" hi clear CursorLineNr
" hi CursorLine guibg=#262A2F
" hi CursorLineNr guibg=#262A2F
" hi CursorLineNr guifg=#BD6B97

