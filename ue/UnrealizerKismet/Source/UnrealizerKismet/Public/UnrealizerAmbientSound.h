#pragma once

#include "Sound/AmbientSound.h"
#include "TimerManager.h"
#include "UnrealizerAmbientSound.generated.h"

class USoundWave;
enum class EAudioComponentPlayState : uint8;

USTRUCT(BlueprintType)
struct FUnrealizerAmbientSlot
{
    GENERATED_BODY()

    UPROPERTY(EditAnywhere, Category = "Ambience")
    TObjectPtr<USoundWave> Wave;

    UPROPERTY(EditAnywhere, Category = "Ambience")
    float Weight = 1.0f;

    UPROPERTY(EditAnywhere, Category = "Ambience")
    float Volume = 1.0f;

    UPROPERTY(EditAnywhere, Category = "Ambience")
    float Pitch = 1.0f;
};

/** Plays weighted one-shots separated by a random pause. */
UCLASS()
class UNREALIZERKISMET_API AUnrealizerAmbientSound : public AAmbientSound
{
    GENERATED_BODY()

public:
    AUnrealizerAmbientSound();

    UPROPERTY(EditAnywhere, Category = "Ambience")
    TArray<FUnrealizerAmbientSlot> Slots;

    UPROPERTY(EditAnywhere, Category = "Ambience")
    FVector2D DelaySeconds = FVector2D(1.0, 1.0);

    UPROPERTY(EditAnywhere, Category = "Ambience")
    bool bStartOnBeginPlay = true;

protected:
    virtual void BeginPlay() override;
    virtual void EndPlay(const EEndPlayReason::Type EndPlayReason) override;

private:
    void OnPlayStateChanged(const UAudioComponent* Component, EAudioComponentPlayState State);
    void QueueNext();
    void PlayNext();

    FTimerHandle NextSoundTimer;
};
