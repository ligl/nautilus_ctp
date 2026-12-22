// Controlled query-only Trader ABI fixture, not a real brokerage SDK.
#include "ThostFtdcTraderApi.h"
#include <cstdio>
#include <cstdlib>
#include <cstring>

namespace {
unsigned discovery_requests = 0;
class ProviderFixture final : public CThostFtdcTraderApi {
public:
    void RegisterSpi(CThostFtdcTraderSpi* spi) override { spi_ = spi; }
    void Init() override { std::puts("FIXTURE open"); std::fflush(stdout); spi_->OnFrontConnected(); }
    void Release() override {
        if (hold_release_) {
            std::puts("FIXTURE release waiting");
            std::fflush(stdout);
            // External controller releases this deliberately blocked test
            // worker only after witnessing a pending successor load.
            if (std::getchar() != 'R') std::abort();
        }
        std::puts("FIXTURE released");
        std::fflush(stdout);
        delete this;
    }
    int ReqUserLogin(CThostFtdcReqUserLoginField*, int id) override {
        CThostFtdcRspUserLoginField row{};
        std::strcpy(row.BrokerID, "0000");
        std::strcpy(row.UserID, "fixture");
        std::strcpy(row.TradingDay, "20261208");
        spi_->OnRspUserLogin(&row, nullptr, id, true);
        return 0;
    }
    int ReqQryInstrument(CThostFtdcQryInstrumentField* request, int id) override {
        std::printf("FIXTURE query %s id=%d\n", request->InstrumentID, id);
        std::fflush(stdout);
        if (request->InstrumentID[0] == '\0') {
            ++discovery_requests;
            CThostFtdcInstrumentField row{};
            std::strcpy(row.ExchangeID, "SHFE");
            std::strcpy(row.ProductID, "rb");
            std::strcpy(row.OpenDate, "20260116");
            std::strcpy(row.ExpireDate, "20270115");
            row.VolumeMultiple = 10;
            row.PriceTick = 1.0;
            row.MinLimitOrderVolume = 1;
            row.MaxLimitOrderVolume = 200;
            row.MinMarketOrderVolume = 1;
            row.MaxMarketOrderVolume = 200;
            row.ProductClass = THOST_FTDC_PC_Futures;
            const auto emit_futures = [&](unsigned count, bool duplicate) {
                for (unsigned i = 0; i < count; ++i) {
                    const unsigned n = duplicate ? 0 : i;
                    // Distinct valid YYMM values; additional products cover overflow.
                    std::snprintf(row.ProductID, sizeof(row.ProductID), "zz%c", char('a' + n / 1200));
                    row.DeliveryYear = 2000 + (n % 1200) / 12;
                    row.DeliveryMonth = 1 + n % 12;
                    // ProductID above is exactly three ASCII characters.
                    std::snprintf(row.InstrumentID, sizeof(row.InstrumentID), "%.3s%02d%02d",
                                  row.ProductID, row.DeliveryYear % 100, row.DeliveryMonth);
                    spi_->OnRspQryInstrument(&row, nullptr, id, false);
                }
            };
            switch (discovery_requests) {
            case 1:
                emit_futures(512, false);
                row.ProductClass = THOST_FTDC_PC_Options;
                for (unsigned i = 0; i < 10000; ++i) {
                    spi_->OnRspQryInstrument(&row, nullptr, id, false);
                }
                std::strcpy(row.ExchangeID, "TTS");
                std::strcpy(row.InstrumentID, "TEST");
                row.ProductClass = THOST_FTDC_PC_Futures;
                spi_->OnRspQryInstrument(&row, nullptr, id, true);
                return 0;
            case 2: emit_futures(2, true); break;
            case 3: {
                emit_futures(1, false);
                row.ProductClass = THOST_FTDC_PC_Options;
                CThostFtdcRspInfoField error{};
                error.ErrorID = 42;
                spi_->OnRspQryInstrument(&row, &error, id, true);
                return 0;
            }
            case 4: emit_futures(4097, false); break;
            case 5: break;
            default: std::abort();
            }
            spi_->OnRspQryInstrument(nullptr, nullptr, id, true);
            return 0;
        }
        if (std::strcmp(request->InstrumentID, "cancel2701") == 0) {
            hold_release_ = true;
            return 0;
        }
        if (std::strcmp(request->InstrumentID, "silent2701") == 0) return 0;
        CThostFtdcInstrumentField row{};
        std::strcpy(row.InstrumentID, request->InstrumentID);
        std::strcpy(row.ExchangeID, "SHFE");
        const auto symbol_len = std::strlen(request->InstrumentID);
        std::memcpy(row.ProductID, request->InstrumentID, symbol_len - 4);
        row.DeliveryYear = 2027;
        row.DeliveryMonth = 1;
        std::strcpy(row.OpenDate, "20260116");
        std::strcpy(row.ExpireDate, "20270115");
        row.ProductClass = THOST_FTDC_PC_Futures;
        row.VolumeMultiple = 10;
        row.PriceTick = std::strcmp(request->InstrumentID, "bad2701") == 0 ? 0.0 : 1.0;
        row.MinLimitOrderVolume = 1;
        row.MaxLimitOrderVolume = 100;
        row.MinMarketOrderVolume = 1;
        row.MaxMarketOrderVolume = 50;
        // Separate terminal callback also exercises the completed-query gate.
        spi_->OnRspQryInstrument(&row, nullptr, id, false);
        spi_->OnRspQryInstrument(nullptr, nullptr, id, true);
        return 0;
    }
#include "provider-unimplemented.inc"
private:
    CThostFtdcTraderSpi* spi_ = nullptr;
    bool hold_release_ = false;
};
}

#if FIXTURE_HAS_PRODUCTION_MODE
CThostFtdcTraderApi* CThostFtdcTraderApi::CreateFtdcTraderApi(const char*, bool) {
#else
CThostFtdcTraderApi* CThostFtdcTraderApi::CreateFtdcTraderApi(const char*) {
#endif
    return new ProviderFixture;
}
const char* CThostFtdcTraderApi::GetApiVersion() { return FIXTURE_VERSION; }
