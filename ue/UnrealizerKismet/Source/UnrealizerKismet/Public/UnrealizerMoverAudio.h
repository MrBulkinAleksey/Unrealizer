#pragma once

#include "GameFramework/Actor.h"
#include "Sound/SoundAttenuation.h"
#include "UnrealizerMoverAudio.generated.h"

class UAudioComponent;
class USoundWave;

USTRUCT(BlueprintType)
struct FUnrealizerMoverCue
{
    GENERATED_BODY()

    UPROPERTY(EditAnywhere, Category = "Mover Audio")
    TObjectPtr<USoundWave> Wave = nullptr;

    UPROPERTY(EditAnywhere, Category = "Mover Audio")
    FSoundAttenuationSettings Attenuation;

    UPROPERTY(EditAnywhere, Category = "Mover Audio")
    FVector2D Volume = FVector2D(1.0, 1.0);

    UPROPERTY(EditAnywhere, Category = "Mover Audio")
    FVector2D Pitch = FVector2D(1.0, 1.0);
};

/** Plays authored start, travel and arrival cues for a two-stop mover. */
UCLASS()
class UNREALIZERKISMET_API AUnrealizerMoverAudio : public AActor
{
    GENERATED_BODY()

public:
    AUnrealizerMoverAudio();

    UPROPERTY(EditAnywhere, Category = "Mover Audio")
    TObjectPtr<AActor> Mover = nullptr;

    UPROPERTY(EditAnywhere, Category = "Mover Audio")
    FVector TravelDirection = FVector::UpVector;

    UPROPERTY(EditAnywhere, Category = "Mover Audio")
    TMap<FName, FUnrealizerMoverCue> Cues;

    virtual void Tick(float DeltaSeconds) override;

protected:
    virtual void BeginPlay() override;

private:
    void PlayCue(UAudioComponent& Component, FName Name);

    UPROPERTY()
    TObjectPtr<UAudioComponent> StartAudio;

    UPROPERTY()
    TObjectPtr<UAudioComponent> TravelAudio;

    UPROPERTY()
    TObjectPtr<UAudioComponent> ArrivalAudio;

    FVector PreviousLocation = FVector::ZeroVector;
    int32 Direction = 0;
};
