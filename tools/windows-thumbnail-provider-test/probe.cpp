// SPDX-License-Identifier: GPL-3.0-or-later
// Independent native COM consumer; shares only the existing read-only path/BMP helpers.
#define wmain mixtape_shell_probe_unused_main
#include "../windows-thumbnail-probe/probe.cpp"
#undef wmain
#include <thumbcache.h>
#include <shlwapi.h>

using GetFactory = HRESULT (WINAPI*)(REFCLSID, REFIID, void**);
using CanUnload = HRESULT (WINAPI*)();
const CLSID mixtapeWav = {0xc8b9a14f,0xe005,0x4c2b,{0xb1,0x8e,0x15,0x7a,0xc2,0x12,0x13,0x6c}};

int wmain(int argc, wchar_t** argv) {
    if(argc!=4){std::cout<<"{\"error\":\"usage: ProviderProbe DLL INPUT_WAV NEW_BMP\"}\n";return 2;}
    std::wstring root=owned_root();
    if(root.empty()){std::cout<<"{\"error\":\"MIXTAPE_THUMBNAIL_ROOT is not set; point it at the owned root, e.g. D:/mixtape-thumbnails\"}\n";return 2;}
    if(!local_plain_path(argv[1]) || !local_plain_path(argv[2]) || !local_plain_path(argv[3])
        || _wcsnicmp(argv[1],root.c_str(),root.size())!=0 || _wcsnicmp(argv[3],root.c_str(),root.size())!=0) {
        std::cout<<"{\"error\":\"plain_local_paths_and_owned_root_dll_output_required\"}\n";return 2;
    }
    HANDLE lease=CreateFileW(argv[2],GENERIC_READ,FILE_SHARE_READ,nullptr,OPEN_EXISTING,FILE_FLAG_OPEN_REPARSE_POINT,nullptr);
    if(lease==INVALID_HANDLE_VALUE){std::cout<<"{\"error\":\"input_read_only_lease_failed\"}\n";return 3;}
    HRESULT init=CoInitializeEx(nullptr,COINIT_APARTMENTTHREADED);
    if(FAILED(init)){CloseHandle(lease);std::cout<<"{\"error\":\"COM_init_failed\"}\n";return 3;}
    HMODULE dll=LoadLibraryExW(argv[1],nullptr,LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR|LOAD_LIBRARY_SEARCH_SYSTEM32);
    if(!dll){CoUninitialize();CloseHandle(lease);std::cout<<"{\"error\":\"DLL_load_failed\"}\n";return 3;}
    GetFactory getFactory=reinterpret_cast<GetFactory>(GetProcAddress(dll,"DllGetClassObject"));
    CanUnload canUnload=reinterpret_cast<CanUnload>(GetProcAddress(dll,"DllCanUnloadNow"));
    if(!getFactory||!canUnload){FreeLibrary(dll);CoUninitialize();CloseHandle(lease);std::cout<<"{\"error\":\"exports_missing\"}\n";return 3;}
    const HRESULT initialUnload=canUnload();
    void* foreign=nullptr;const CLSID unknown={};
    const HRESULT unknownClass=getFactory(unknown,IID_IClassFactory,&foreign);
    const HRESULT nullOutput=getFactory(mixtapeWav,IID_IClassFactory,nullptr);
    IClassFactory* factory=nullptr;
    HRESULT hr=getFactory(mixtapeWav,IID_PPV_ARGS(&factory));
    const HRESULT factoryUnload=canUnload();
    IThumbnailProvider* provider=nullptr;IInitializeWithStream* initialize=nullptr;IStream* stream=nullptr;
    HRESULT aggregation=E_FAIL,unlockUnderflow=E_FAIL,secondInit=E_FAIL,writeMode=E_FAIL;
    HRESULT zeroSize=E_FAIL,hugeSize=E_FAIL,nullBitmap=E_FAIL,bitmapExport=S_FALSE;
    HBITMAP bitmap=nullptr;WTS_ALPHATYPE alpha=WTSAT_UNKNOWN;LONG width=0,height=0;
    if(SUCCEEDED(hr)) {
        aggregation=factory->CreateInstance(factory,IID_IThumbnailProvider,&foreign);
        unlockUnderflow=factory->LockServer(FALSE);
        hr=factory->CreateInstance(nullptr,IID_PPV_ARGS(&provider));
    }
    if(SUCCEEDED(hr))hr=provider->QueryInterface(IID_PPV_ARGS(&initialize));
    if(SUCCEEDED(hr))hr=SHCreateStreamOnFileEx(argv[2],STGM_READ|STGM_SHARE_DENY_WRITE,FILE_ATTRIBUTE_NORMAL,FALSE,nullptr,&stream);
    if(SUCCEEDED(hr)) {
        writeMode=initialize->Initialize(stream,STGM_READWRITE);
        hr=initialize->Initialize(stream,STGM_READ);
        secondInit=initialize->Initialize(stream,STGM_READ);
    }
    const HRESULT initialized=hr;
    if(provider) {
        zeroSize=provider->GetThumbnail(0,&bitmap,&alpha);
        hugeSize=provider->GetThumbnail(1025,&bitmap,&alpha);
        nullBitmap=provider->GetThumbnail(256,nullptr,&alpha);
    }
    if(SUCCEEDED(hr))hr=provider->GetThumbnail(256,&bitmap,&alpha);
    if(SUCCEEDED(hr)&&bitmap)bitmapExport=save_bitmap(bitmap,argv[3],width,height);
    const bool thumbnail=SUCCEEDED(hr)&&bitmap;
    const WTS_ALPHATYPE actualAlpha=alpha;
    if(bitmap)DeleteObject(bitmap);
    if(stream)stream->Release();if(initialize)initialize->Release();if(provider)provider->Release();
    if(factory)factory->Release();
    const HRESULT finalUnload=canUnload();
    std::cout<<"{\"schema\":\"mixtape.wav-provider-native-consumer.v1\",\"input\":"<<quoted(utf8(argv[2]))
        <<",\"output\":"<<quoted(utf8(argv[3]))<<",\"initialize_hresult\":"<<quoted(hexhr(initialized))
        <<",\"thumbnail_hresult\":"<<quoted(hexhr(hr))<<",\"bitmap_export_hresult\":"<<quoted(hexhr(bitmapExport))
        <<",\"thumbnail_available\":"<<(thumbnail?"true":"false")<<",\"width\":"<<width<<",\"height\":"<<height<<",\"alpha\":"<<actualAlpha
        <<",\"initial_unload_hresult\":"<<quoted(hexhr(initialUnload))<<",\"factory_unload_hresult\":"<<quoted(hexhr(factoryUnload))
        <<",\"final_unload_hresult\":"<<quoted(hexhr(finalUnload))<<",\"unknown_class_hresult\":"<<quoted(hexhr(unknownClass))
        <<",\"null_factory_output_hresult\":"<<quoted(hexhr(nullOutput))<<",\"aggregation_hresult\":"<<quoted(hexhr(aggregation))
        <<",\"unlock_underflow_hresult\":"<<quoted(hexhr(unlockUnderflow))<<",\"write_mode_hresult\":"<<quoted(hexhr(writeMode))
        <<",\"second_initialize_hresult\":"<<quoted(hexhr(secondInit))<<",\"zero_size_hresult\":"<<quoted(hexhr(zeroSize))
        <<",\"huge_size_hresult\":"<<quoted(hexhr(hugeSize))<<",\"null_bitmap_hresult\":"<<quoted(hexhr(nullBitmap))
        <<",\"source_write\":false,\"registry_write\":false}\n";
    if(finalUnload==S_OK)FreeLibrary(dll);CoUninitialize();CloseHandle(lease);
    return initialUnload!=S_OK||finalUnload!=S_OK||(thumbnail&&FAILED(bitmapExport))?3:0;
}
