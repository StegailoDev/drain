package main

import (
	"fmt"
	"os"

	"github.com/lib/pq"
	"gorm.io/driver/postgres"
	"gorm.io/gorm"

	"made/models"
)

func main() {
	db, err := gorm.Open(postgres.Open(os.Getenv("DATABASE_URL")), &gorm.Config{})
	check(err)
	if os.Args[1] == "make" {
		check(db.AutoMigrate(models.Models()...))
		return
	}
	no := false
	user := models.User{Email: "a@b.c", Tags: pq.StringArray{"x", "y"}, Active: &no}
	check(db.Create(&user).Error)
	var again models.User
	check(db.First(&again, user.ID).Error)
	// False is not taken for "not given".
	expect(*again.Active == false && *again.Name == "nobody" && *again.Plan == models.PlanFree, again)
	expect(len(again.Tags) == 2, again.Tags)
	check(db.Create(&models.Profile{UserID: user.ID, Type: "t"}).Error)
	var profile models.Profile
	check(db.Preload("User").First(&profile).Error)
	expect(*profile.Big == 9007199254740993 && profile.User.Email == "a@b.c", profile)
}

func check(err error) {
	if err != nil {
		panic(err)
	}
}

func expect(ok bool, what any) {
	if !ok {
		panic(fmt.Sprintf("%+v", what))
	}
}
