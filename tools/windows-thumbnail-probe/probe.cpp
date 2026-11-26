// SPDX-License-Identifier: GPL-3.0-or-later
// Read-only Windows Shell thumbnail canary. Uses the documented image-factory
// API; never registers a handler, changes associations, or edits input files.
#include <windows.h>
#include <shobjidl.h>
#include <propsys.h>
#include <propkey.h>
#include <iostream>
#include <sstream>
#include <vector>
#include <string>
#include <iomanip>
#include <cwctype>

bool local_plain_path(const wchar_t* path) {
    if (!path || wcslen(path)<4 || !iswalpha(path[0]) || path[1]!=L':' || path[2]!=L'\\')return false;
    std::vector<wchar_t> normalized(32768);
    DWORD length=GetFullPathNameW(path,static_cast<DWORD>(normalized.size()),normalized.data(),nullptr);
    if (!length || length>=normalized.size() || _wcsicmp(path,normalized.data())!=0)return false;
    std::wstring prefix=normalized.data();
    for(size_t i=3;i<=prefix.size();++i) {
        if(i<prefix.size() && prefix[i]!=L'\\')continue;
        std::wstring part=prefix.substr(0,i);DWORD attrs=GetFileAttributesW(part.c_str());
        if(attrs!=INVALID_FILE_ATTRIBUTES && (attrs&FILE_ATTRIBUTE_REPARSE_POINT))return false;
        if(attrs==INVALID_FILE_ATTRIBUTES && i<prefix.size())return false;
    }
    return true;
}

std::wstring owned_root() {
    // The owned output root is machine configuration, never a literal in this
    // public source file. Unset -> the probe refuses to run (loud error below).
    wchar_t buffer[32768];
    DWORD length=GetEnvironmentVariableW(L"MIXTAPE_THUMBNAIL_ROOT",buffer,32768);
    if (!length || length>=32768) return std::wstring();
    std::wstring root(buffer,length);
    while(!root.empty() && (root.back()==L'\\' || root.back()==L'/')) root.pop_back();
    if(root.size()<2 || root[1]!=L':') return std::wstring();
    root.push_back(L'\\');
    return root;
}

std::string utf8(const wchar_t* s) {
    if (!s || !*s) return "";
    int n=WideCharToMultiByte(CP_UTF8,WC_ERR_INVALID_CHARS,s,-1,nullptr,0,nullptr,nullptr);
    if (n<=0) return "";
    std::string out(n,'\0');WideCharToMultiByte(CP_UTF8,WC_ERR_INVALID_CHARS,s,-1,out.data(),n,nullptr,nullptr);out.pop_back();return out;
}
std::string quoted(const std::string& s) {
    std::ostringstream out;out<<'"';for (unsigned char c:s) {
        if (c=='"'||c=='\\')out<<'\\'<<c;
        else if(c<32)out<<"\\u"<<std::hex<<std::setw(4)<<std::setfill('0')<<static_cast<unsigned>(c);
        else out<<c;
    }out<<'"';return out.str();
}
std::string hexhr(HRESULT hr) {
    std::ostringstream out;out<<"0x"<<std::hex<<std::setw(8)<<std::setfill('0')<<static_cast<unsigned long>(hr);return out.str();
}
HRESULT save_bitmap(HBITMAP bitmap,const wchar_t* path,LONG& width,LONG& height) {
    BITMAP bm{};if(!GetObject(bitmap,sizeof(bm),&bm))return HRESULT_FROM_WIN32(GetLastError());
    width=bm.bmWidth;height=bm.bmHeight;
    if(width<=0||height<=0||width>4096||height>4096)return E_INVALIDARG;
    BITMAPINFO info{};info.bmiHeader.biSize=sizeof(BITMAPINFOHEADER);info.bmiHeader.biWidth=width;info.bmiHeader.biHeight=-height;
    info.bmiHeader.biPlanes=1;info.bmiHeader.biBitCount=32;info.bmiHeader.biCompression=BI_RGB;
    std::vector<BYTE> pixels(static_cast<size_t>(width)*height*4);
    HDC dc=GetDC(nullptr);if(!dc)return E_FAIL;
    int rows=GetDIBits(dc,bitmap,0,static_cast<UINT>(height),pixels.data(),&info,DIB_RGB_COLORS);ReleaseDC(nullptr,dc);
    if(rows!=height)return E_FAIL;
    BITMAPFILEHEADER header{};header.bfType=0x4d42;header.bfOffBits=sizeof(header)+sizeof(info.bmiHeader);header.bfSize=header.bfOffBits+static_cast<DWORD>(pixels.size());
    HANDLE file=CreateFileW(path,GENERIC_WRITE,0,nullptr,CREATE_NEW,FILE_ATTRIBUTE_NORMAL,nullptr);
    if(file==INVALID_HANDLE_VALUE)return HRESULT_FROM_WIN32(GetLastError());
    DWORD n=0;bool ok=WriteFile(file,&header,sizeof(header),&n,nullptr)&&n==sizeof(header);
    ok=ok&&WriteFile(file,&info.bmiHeader,sizeof(info.bmiHeader),&n,nullptr)&&n==sizeof(info.bmiHeader);
    ok=ok&&WriteFile(file,pixels.data(),static_cast<DWORD>(pixels.size()),&n,nullptr)&&n==pixels.size();
    ok=ok&&FlushFileBuffers(file);CloseHandle(file);return ok?S_OK:E_FAIL;
}
int wmain(int argc,wchar_t** argv) {
    if(argc!=3){std::cout<<"{\"error\":\"usage: MixtapeThumbnailProbe INPUT OUTPUT_NEW_BMP\"}\n";return 2;}
    std::wstring root=owned_root();
    if(root.empty()){std::cout<<"{\"error\":\"MIXTAPE_THUMBNAIL_ROOT is not set; point it at the owned output root, e.g. D:/mixtape-thumbnails\"}\n";return 2;}
    // Test outputs stay under the configured owned root. Source files are never opened for write.
    if(_wcsnicmp(argv[2],root.c_str(),root.size())!=0 || !local_plain_path(argv[2]) || !local_plain_path(argv[1])){std::cout<<"{\"error\":\"plain_local_input_and_owned_root_output_required\"}\n";return 2;}
    HANDLE pinned=CreateFileW(argv[1],GENERIC_READ,FILE_SHARE_READ,nullptr,OPEN_EXISTING,FILE_FLAG_OPEN_REPARSE_POINT,nullptr);
    if(pinned==INVALID_HANDLE_VALUE){std::cout<<"{\"error\":\"input_read_only_lease_failed\"}\n";return 3;}
    HRESULT initialized=CoInitializeEx(nullptr,COINIT_APARTMENTTHREADED);
    if(FAILED(initialized)) {
        CloseHandle(pinned);
        std::cout<<"{\"error\":\"COM_initialization_failed\",\"hresult\":"<<quoted(hexhr(initialized))<<"}\n";
        return 3;
    }
    IShellItemImageFactory* factory=nullptr;
    HRESULT hr=SHCreateItemFromParsingName(argv[1],nullptr,IID_PPV_ARGS(&factory));
    HBITMAP bitmap=nullptr;LONG width=0,height=0;HRESULT exporthr=S_FALSE;
    if(SUCCEEDED(hr))hr=factory->GetImage(SIZE{256,256},static_cast<SIIGBF>(SIIGBF_THUMBNAILONLY|SIIGBF_BIGGERSIZEOK),&bitmap);
    if(SUCCEEDED(hr)&&bitmap)exporthr=save_bitmap(bitmap,argv[2],width,height);
    std::cout<<"{\"schema\":\"mixtape.windows-thumbnail-probe.v1\",\"input\":"<<quoted(utf8(argv[1]))
        <<",\"output\":"<<quoted(utf8(argv[2]))<<",\"thumbnail_hresult\":"<<quoted(hexhr(hr))
        <<",\"bitmap_export_hresult\":"<<quoted(hexhr(exporthr))<<",\"thumbnail_available\":"<<(SUCCEEDED(hr)&&bitmap?"true":"false")
        <<",\"width\":"<<width<<",\"height\":"<<height<<",\"source_write\":false,\"registry_write\":false,\"icon_fallback_permitted\":false}\n";
    if(bitmap)DeleteObject(bitmap);if(factory)factory->Release();CoUninitialize();CloseHandle(pinned);
    // A supported, negative observation is still a valid probe result. Inspect
    // thumbnail_available; never turn an icon-only response into an artwork pass.
    return SUCCEEDED(hr)&&FAILED(exporthr)?3:0;
}
